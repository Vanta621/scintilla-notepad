//! Editor canvas pointer (mouse click, drag-select, wheel/trackpad scroll) handlers.

use std::time::Instant;

use gpui::{
    Context, CursorStyle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta,
    ScrollEvent, Window,
};

use super::super::editor::ScrollbarAxis;
use super::super::root_view::{
    AutoscrollTarget, ContextMenu, MiddleAutoscroll, RootView, ScrollbarDrag, SidebarDrag,
    SidebarResizeDrag, SpellTarget, Stage,
};
use super::super::settings::scrollbar::{
    ScrollThumbMetrics, ScrollbarHit, SettingsScrollbarDrag, SettingsScrollbarTarget,
};

pub(crate) const AUTOSCROLL_DEADZONE_PX: f32 = 14.0;

/// Compute `(vx, vy)` in logical pixels per second from `(dx, dy)` offset
/// relative to the middle-click autoscroll anchor.
pub(crate) fn autoscroll_velocity_px_per_sec(
    dx: f32,
    dy: f32,
    allow_horizontal: bool,
) -> (f32, f32) {
    let axis = |d: f32| -> f32 {
        let abs = d.abs();
        if abs <= AUTOSCROLL_DEADZONE_PX {
            return 0.0;
        }
        let excess = abs - AUTOSCROLL_DEADZONE_PX;
        let speed = (excess * 4.5 + excess * excess * 0.085).min(9000.0);
        speed * d.signum()
    };
    let vx = if allow_horizontal { axis(dx) } else { 0.0 };
    let vy = axis(dy);
    (vx, vy)
}

/// Directional OS cursor matching the active middle-click autoscroll vector.
pub(crate) fn autoscroll_cursor_style(dx: f32, dy: f32, allow_horizontal: bool) -> CursorStyle {
    let eff_dx = if allow_horizontal && dx.abs() > AUTOSCROLL_DEADZONE_PX {
        dx
    } else {
        0.0
    };
    let eff_dy = if dy.abs() > AUTOSCROLL_DEADZONE_PX {
        dy
    } else {
        0.0
    };
    if eff_dx == 0.0 && eff_dy == 0.0 {
        return if allow_horizontal {
            CursorStyle::Crosshair
        } else {
            CursorStyle::ResizeUpDown
        };
    }
    if eff_dx == 0.0 || eff_dy.abs() > eff_dx.abs() * 2.0 {
        if eff_dy < 0.0 {
            CursorStyle::ResizeUp
        } else {
            CursorStyle::ResizeDown
        }
    } else if eff_dy == 0.0 || eff_dx.abs() > eff_dy.abs() * 2.0 {
        if eff_dx < 0.0 {
            CursorStyle::ResizeLeft
        } else {
            CursorStyle::ResizeRight
        }
    } else if (eff_dx > 0.0 && eff_dy > 0.0) || (eff_dx < 0.0 && eff_dy < 0.0) {
        CursorStyle::ResizeUpRightDownLeft
    } else {
        CursorStyle::ResizeUpLeftDownRight
    }
}

impl RootView {
    pub(super) fn on_editor_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_blocking_context_menu() && event.button == MouseButton::Left {
            self.context_menu = None;
            cx.notify();
            return;
        }
        if event.button == MouseButton::Left
            && self.context_menu.as_ref().is_some_and(|m| m.spell_only)
        {
            self.context_menu = None;
        }
        if self.stage != Stage::Editor {
            return;
        }
        if event.button == MouseButton::Middle {
            if self.middle_autoscroll.is_some() {
                self.stop_middle_autoscroll(cx);
            } else {
                self.start_middle_autoscroll(AutoscrollTarget::Editor, event.position, window, cx);
            }
            cx.stop_propagation();
            return;
        }
        if self.middle_autoscroll.is_some() {
            self.stop_middle_autoscroll(cx);
            cx.stop_propagation();
            return;
        }
        self.pointer_pos = Some(event.position);
        let fh = self.focus_handle.clone();
        window.focus(&fh, cx);
        // A new press ends any hold whose release never arrived.
        self.track_hold = None;
        if event.button == MouseButton::Left
            && let Some((axis, bar, on_thumb, grab_offset_px)) = self
                .layout
                .as_ref()
                .and_then(|l| l.hit_scrollbar(event.position))
        {
            self.is_selecting = false;
            self.drag_word = None;
            self.scrollbar_hover = Some(axis);
            if on_thumb {
                self.scrollbar_drag = Some(ScrollbarDrag {
                    axis,
                    grab_offset_px,
                });
            } else {
                // A track press pages, and keeps paging while held. It never
                // turns into a thumb drag.
                self.press_scrollbar_track(axis, bar, event.position, window, cx);
            }
            cx.notify();
            return;
        }
        let Some(pos) = self
            .layout
            .as_ref()
            .and_then(|l| l.char_at_point(event.position))
        else {
            return;
        };
        match event.button {
            MouseButton::Left => {
                self.is_selecting = true;
                self.drag_word = None;
                let Some(tab) = self.active_tab_mut() else {
                    return;
                };
                if event.click_count >= 3 {
                    let (s, e) = tab.buffer.logical_line_range(pos);
                    tab.buffer.set_selection(s, e);
                } else if event.click_count == 2 {
                    if event.modifiers.shift {
                        tab.buffer.extend_selection_to(pos);
                    } else if let Some((s, e)) = tab.buffer.word_range_at(pos) {
                        tab.buffer.set_selection(s, e);
                        self.drag_word = Some((s, e));
                    } else {
                        tab.buffer.collapse(pos);
                    }
                } else if event.modifiers.shift {
                    tab.buffer.extend_selection_to(pos);
                } else {
                    tab.buffer.collapse(pos);
                }
                // Windows 11 Notepad behavior: single-clicking directly on a
                // flagged word opens a smooth spell suggestion popover right
                // below it without blocking typing.
                if event.click_count == 1 && !event.modifiers.shift {
                    self.maybe_open_spell_popover(event.position, true);
                }
                self.mark_session_dirty();
                cx.notify();
            }
            MouseButton::Right => {
                // Secondary click never edits text or the selection: it
                // opens the menu and, only on a real hit over a misspelled
                // word, records that word as the spell target.
                self.maybe_open_spell_popover(event.position, false);
                cx.notify();
            }
            _ => {}
        }
    }

    fn maybe_open_spell_popover(&mut self, click_pos: gpui::Point<gpui::Pixels>, spell_only: bool) {
        let strict_pos = self
            .layout
            .as_ref()
            .and_then(|l| l.strict_char_at_point(click_pos));
        let (spell_target, word, suggestions, misspelled, issue_kind, issue_action, anchor_pos) = {
            let Some(tab) = self.active_tab() else {
                return;
            };
            let hit = strict_pos.and_then(|pos| {
                if tab.spell_rev != tab.rev {
                    return None;
                }
                let pos_utf16 = tab.buffer.char_to_utf16(pos);
                tab.spell_infos
                    .iter()
                    .find(|info| {
                        info.start_utf16 <= pos_utf16
                            && pos_utf16 < info.start_utf16 + info.len_utf16
                    })
                    .map(|info| (info, pos))
            });
            match hit {
                Some((info, _pos)) => {
                    let start = tab.buffer.utf16_to_char(info.start_utf16);
                    let end = tab.buffer.utf16_to_char(info.start_utf16 + info.len_utf16);
                    let word = tab.buffer.slice_chars((start, end));
                    let suggestions: Vec<String> = info.replacement.iter().cloned().collect();
                    let target = SpellTarget {
                        tab_id: tab.id,
                        buffer_rev: tab.buffer.version(),
                        char_range: (start, end),
                    };
                    // Anchor below the flagged word for left-click popovers, or at cursor for right-click.
                    let pos = if spell_only {
                        self.layout
                            .as_ref()
                            .and_then(|l| {
                                l.point_for_char(start).map(|(wx, wy)| {
                                    gpui::point(
                                        l.bounds.left() + wx,
                                        l.bounds.top() + wy + l.line_height + gpui::px(4.0),
                                    )
                                })
                            })
                            .unwrap_or(click_pos)
                    } else {
                        click_pos
                    };
                    (
                        Some(target),
                        word,
                        suggestions,
                        true,
                        info.kind,
                        info.action,
                        pos,
                    )
                }
                None => (
                    None,
                    String::new(),
                    Vec::new(),
                    false,
                    crate::spellcheck::SpellIssueKind::Misspelling,
                    crate::spellcheck::CorrectiveAction::None,
                    click_pos,
                ),
            }
        };
        if spell_only && !misspelled {
            return;
        }
        if misspelled
            && issue_kind == crate::spellcheck::SpellIssueKind::Misspelling
            && suggestions.is_empty()
        {
            self.pending_suggest_word = Some(word.clone());
            let s = crate::ui::lock_shared(&self.shared);
            if let Some(spell) = &s.spell {
                spell.suggest(word.clone());
            }
        }
        self.context_menu_scroll_handle = gpui::ScrollHandle::new();
        self.tab_menu = None;
        self.context_menu = Some(ContextMenu {
            pos: anchor_pos,
            suggestions,
            spell_target,
            word,
            misspelled,
            issue_kind,
            issue_action,
            spell_only,
        });
    }

    pub(super) fn has_active_pointer_drag(&self) -> bool {
        self.middle_autoscroll.is_some()
            || self.track_hold.is_some()
            || self.settings_scrollbar_drag.is_some()
            || self.font_size_dragging
            || self.sidebar_drag.is_some()
            || self.scrollbar_drag.is_some()
            || self.is_selecting
    }

    /// Window-level `Capture` mouse-move handler for active drags and holds.
    /// Runs even when the pointer drifts past the window edge (while Win32
    /// holds `SetCapture`) or behind `.occlude()` overlays, where `div()`'s
    /// hit-test-gated `on_mouse_move` drops events.
    pub(super) fn on_active_drag_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer_pos = Some(event.position);
        if let Some(state) = self.middle_autoscroll.as_mut() {
            state.cursor = event.position;
            let dx = f32::from(state.cursor.x - state.anchor.x);
            let dy = f32::from(state.cursor.y - state.anchor.y);
            if event.pressed_button == Some(MouseButton::Middle)
                && dx.hypot(dy) > AUTOSCROLL_DEADZONE_PX
            {
                state.dragged = true;
            }
            self.drive_middle_autoscroll(window, cx);
            cx.notify();
            return;
        }
        if self.track_hold.is_some() {
            if event.pressed_button != Some(MouseButton::Left) {
                self.track_hold = None;
            } else if self.move_track_hold(event.position) {
                return;
            }
        }
        if self.settings_scrollbar_drag.is_some() {
            if self.stage != Stage::Settings || event.pressed_button != Some(MouseButton::Left) {
                self.settings_scrollbar_drag = None;
                cx.notify();
            }
            return;
        }
        if self.font_size_dragging {
            if event.pressed_button != Some(MouseButton::Left) {
                self.font_size_dragging = false;
                cx.notify();
                return;
            }
            if let Some(bounds) = self.font_size_slider_bounds {
                self.apply_font_size_from_slider_x(event.position.x, bounds, window, cx);
            }
            return;
        }
        if self.sidebar_drag.is_some() {
            if event.pressed_button != Some(MouseButton::Left) {
                self.finish_sidebar_drag(cx);
                return;
            }
            self.update_sidebar_drag(f32::from(event.position.x), window, cx);
            return;
        }
        if self.stage != Stage::Editor {
            if self.scrollbar_drag.take().is_some() || self.scrollbar_hover.take().is_some() {
                cx.notify();
            }
            return;
        }
        if let Some(drag) = self.scrollbar_drag {
            if event.pressed_button != Some(MouseButton::Left) {
                self.scrollbar_drag = None;
                cx.notify();
                return;
            }
            let bar = self.layout.as_ref().and_then(|l| match drag.axis {
                ScrollbarAxis::Vertical => l.v_scrollbar,
                ScrollbarAxis::Horizontal => l.h_scrollbar,
            });
            if let Some(bar) = bar {
                let ratio = bar.ratio_for_drag(drag.axis, event.position, drag.grab_offset_px);
                self.scroll_to_scrollbar_ratio(drag.axis, ratio, bar, Some(window));
                self.mark_session_dirty();
                cx.notify();
            }
            return;
        }
        if self.is_selecting {
            if event.pressed_button != Some(MouseButton::Left) {
                self.is_selecting = false;
                self.drag_word = None;
                return;
            }
            let Some(pos) = self
                .layout
                .as_ref()
                .and_then(|l| l.char_at_point(event.position))
            else {
                return;
            };
            self.extend_drag_selection(pos, cx);
        }
    }

    pub(super) fn on_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer_pos = Some(event.position);
        if self.has_active_pointer_drag() {
            return;
        }
        if self.stage != Stage::Settings && self.settings_scrollbar_hover.take().is_some() {
            cx.notify();
        }
        if self.stage != Stage::Editor {
            if self.scrollbar_hover.take().is_some() {
                cx.notify();
            }
            return;
        }
        let allow_hover = self.open_menu.is_none()
            && self.context_menu.is_none()
            && self.tab_menu.is_none()
            && self.pending_confirm.is_none();
        let next_hover = if allow_hover {
            self.layout
                .as_ref()
                .and_then(|l| l.hit_scrollbar(event.position).map(|(axis, ..)| axis))
        } else {
            None
        };
        // Redraw on every move along a strip too: whether the thumb is
        // highlighted depends on where on it the pointer is.
        if self.scrollbar_hover != next_hover || next_hover.is_some() {
            self.scrollbar_hover = next_hover;
            cx.notify();
        }
    }

    fn extend_drag_selection(&mut self, pos: usize, cx: &mut Context<Self>) {
        let drag_word = self.drag_word;
        if let Some(tab) = self.active_tab_mut() {
            if let Some((ws, we)) = drag_word {
                let word_start = |p: usize| tab.buffer.word_range_at(p).map_or(p, |r| r.0);
                let word_end = |p: usize| tab.buffer.word_range_at(p).map_or(p, |r| r.1);
                let range = if pos <= ws {
                    (word_start(pos), we)
                } else if pos >= we {
                    (ws, word_end(pos))
                } else {
                    (ws, we)
                };
                tab.buffer.set_selection(range.0, range.1);
            } else {
                tab.buffer.extend_selection_to(pos);
            }
        }
        cx.notify();
    }

    /// Edge auto-scroll while drag-selecting: when the pointer sits
    /// beyond the editor bounds, scroll by an amount proportional to
    /// the overshoot (capped per tick); inside the bounds, extend
    /// the selection on the freshest layout. Driven by the 50ms tick
    /// so holding still past the edge keeps scrolling, like Notepad.
    pub(crate) fn drag_select_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        enum DragTick {
            Dy(f32),
            Dx(f32),
            Extend(usize),
            None,
        }
        let action = {
            let (Some(pos), Some(layout)) = (self.pointer_pos, self.layout.as_ref()) else {
                return;
            };
            let bounds = layout.bounds;
            let lh = f32::from(layout.line_height).max(1.0);
            if pos.y > bounds.bottom() {
                DragTick::Dy((f32::from(pos.y - bounds.bottom()) * 3.0).clamp(lh * 3.0, lh * 12.0))
            } else if pos.y < bounds.top() {
                DragTick::Dy(-(f32::from(bounds.top() - pos.y) * 3.0).clamp(lh * 3.0, lh * 12.0))
            } else if !layout.wrap && pos.x > bounds.right() {
                DragTick::Dx((f32::from(pos.x - bounds.right()) * 4.5).clamp(72.0, 640.0))
            } else if !layout.wrap && pos.x < bounds.left() {
                DragTick::Dx(-(f32::from(bounds.left() - pos.x) * 4.5).clamp(72.0, 640.0))
            } else {
                match layout.char_at_point(pos) {
                    Some(c) => DragTick::Extend(c),
                    None => DragTick::None,
                }
            }
        };
        match action {
            DragTick::Dy(dy) => {
                self.scroll_by_pixels(dy, Some(window));
                self.mark_session_dirty();
                cx.notify();
            }
            DragTick::Dx(dx) => {
                let max_x = self
                    .layout
                    .as_ref()
                    .map(|layout| {
                        let max_row_w = layout
                            .rows
                            .iter()
                            .map(|r| f32::from(r.shaped.width()))
                            .fold(0.0f32, f32::max);
                        (max_row_w + 16.0 - f32::from(layout.bounds.size.width)).max(0.0)
                    })
                    .unwrap_or(0.0);
                if let Some(tab) = self.active_tab_mut() {
                    let max_x = max_x.max(tab.scroll_x);
                    tab.scroll_x = (tab.scroll_x + dx).clamp(0.0, max_x);
                }
                self.mark_session_dirty();
                cx.notify();
            }
            DragTick::Extend(pos) => self.extend_drag_selection(pos, cx),
            DragTick::None => {}
        }
    }

    pub(super) fn on_root_middle_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .overlay_out_close
            .is_some_and(|(_, btn, _)| btn == MouseButton::Middle)
        {
            self.overlay_out_close = None;
        }
        if self.middle_autoscroll.is_some_and(|s| s.dragged) {
            self.stop_middle_autoscroll(cx);
        }
    }

    pub(crate) fn start_middle_autoscroll(
        &mut self,
        target: AutoscrollTarget,
        anchor: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        self.tab_menu = None;
        self.settings_popover = None;
        self.is_selecting = false;
        self.drag_word = None;
        self.scrollbar_drag = None;
        self.track_hold = None;
        self.settings_scrollbar_drag = None;
        self.middle_autoscroll = Some(MiddleAutoscroll {
            target,
            anchor,
            cursor: anchor,
            dragged: false,
            last_step: Instant::now(),
        });
        self.drive_middle_autoscroll(window, cx);
        cx.notify();
    }

    pub(crate) fn stop_middle_autoscroll(&mut self, cx: &mut Context<Self>) {
        if self.middle_autoscroll.take().is_some() {
            self.middle_autoscroll_animating = false;
            cx.notify();
        }
    }

    fn drive_middle_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.middle_autoscroll_animating || self.middle_autoscroll.is_none() {
            return;
        }
        self.middle_autoscroll_animating = true;
        let entity = cx.entity();
        window.on_next_frame(move |window, cx| {
            entity.update(cx, |v, cx| {
                v.step_middle_autoscroll(window, cx);
            });
        });
    }

    fn step_middle_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.middle_autoscroll_animating = false;
        let Some(state) = self.middle_autoscroll.as_mut() else {
            return;
        };
        let target = state.target;
        let stage_valid = match target {
            AutoscrollTarget::Editor => self.stage == Stage::Editor,
            AutoscrollTarget::Settings => self.stage == Stage::Settings && !self.license_open,
        };
        if !stage_valid {
            self.middle_autoscroll = None;
            return;
        }
        let now = Instant::now();
        let dt = now
            .duration_since(state.last_step)
            .as_secs_f32()
            .clamp(0.001, 0.05);
        state.last_step = now;
        let dx = f32::from(state.cursor.x - state.anchor.x);
        let dy = f32::from(state.cursor.y - state.anchor.y);

        match target {
            AutoscrollTarget::Editor => {
                let wrap_on = self.settings().word_wrap;
                let (vx, vy) = autoscroll_velocity_px_per_sec(dx, dy, !wrap_on);

                let mut moved = false;
                if vy != 0.0 {
                    self.scroll_by_pixels(vy * dt, Some(window));
                    moved = true;
                }
                if vx != 0.0 && !wrap_on {
                    let max_scroll_x = self.layout.as_ref().and_then(|layout| {
                        let tab = self.active_tab()?;
                        if layout.tab_id != tab.id {
                            return None;
                        }
                        let max_row_w = layout
                            .rows
                            .iter()
                            .map(|r| f32::from(r.shaped.width()))
                            .fold(0.0_f32, f32::max);
                        let view_w = f32::from(layout.bounds.size.width);
                        Some((max_row_w + 16.0 - view_w).max(0.0))
                    });
                    if let Some(tab) = self.active_tab_mut() {
                        let mut next = (tab.scroll_x + vx * dt).max(0.0);
                        if let Some(max_x) = max_scroll_x {
                            next = next.min(max_x.max(tab.scroll_x));
                        }
                        if (next - tab.scroll_x).abs() > 0.01 {
                            tab.scroll_x = next;
                            moved = true;
                        }
                    }
                }
                if moved {
                    self.mark_session_dirty();
                    cx.notify();
                }
            }
            AutoscrollTarget::Settings => {
                let (_, vy) = autoscroll_velocity_px_per_sec(dx, dy, false);
                if vy != 0.0 {
                    let max_y = f32::from(self.settings_scroll_handle.max_offset().y).max(0.0);
                    let cur_y = -f32::from(self.settings_scroll_handle.offset().y);
                    let next_y = (cur_y + vy * dt).clamp(0.0, max_y);
                    if (next_y - cur_y).abs() > 0.01 {
                        self.settings_scroll_handle
                            .set_offset(gpui::point(gpui::px(0.0), gpui::px(-next_y)));
                        cx.notify();
                    }
                }
            }
        }
        self.drive_middle_autoscroll(window, cx);
    }

    pub(super) fn on_root_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending_drag = {
            let wid = window.window_handle().window_id();
            let mut s = crate::ui::lock_shared(&self.shared);
            if s.active_tab_drag
                .is_some_and(|drag| drag.source_window_id == wid)
            {
                s.active_tab_drag.take()
            } else {
                None
            }
        };
        if self.tab_drop_target.take().is_some() {
            cx.notify();
        }
        if let Some(drag) = pending_drag {
            self.finish_tab_drag(drag.tab_id, event.position, window, cx);
        }
        self.pointer_pos = None;
        self.is_selecting = false;
        self.drag_word = None;
        if self
            .overlay_out_close
            .is_some_and(|(_, btn, _)| btn == MouseButton::Left)
        {
            self.overlay_out_close = None;
        }
        if self.font_size_dragging {
            self.font_size_dragging = false;
            cx.notify();
        }
        if self.settings_scrollbar_drag.take().is_some() {
            cx.notify();
        }
        if self.sidebar_drag.is_some() {
            self.finish_sidebar_drag(cx);
        }
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
        if self.track_hold.take().is_some() {
            cx.notify();
        }
    }

    /// Resolve a tab drag released outside any same-window tab chip:
    /// - Over another Scintilla window (respecting real OS Z-order) -> attach.
    /// - Outside all Scintilla windows, or past the strip's tear-off band in
    ///   the source window -> detach into a new window at the cursor.
    /// - Still inside the source strip's hysteresis band -> cancel cleanly.
    fn finish_tab_drag(
        &mut self,
        tab_id: u64,
        release_pos: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scale = window.scale_factor().max(0.1);
        let hit = cursor_screen_hit();
        let drop_logical = hit.map(|(px_x, px_y, _)| (px_x as f32 / scale, px_y as f32 / scale));
        let hit_hwnd = hit.and_then(|(_, _, h)| h);

        // 1. Check whether the cursor landed on another Scintilla window
        //    (respecting OS Z-order so obscured windows behind other apps
        //    are never falsely targeted).
        if let Some(target_hwnd) = hit_hwnd
            && Some(target_hwnd) != self.hwnd_raw
        {
            let self_id = cx.entity_id();
            let roots = crate::ui::lock_shared(&self.shared).roots.clone();
            let mut matched = None;
            for weak in roots {
                let Some(entity) = weak.upgrade() else {
                    continue;
                };
                if entity.entity_id() == self_id {
                    continue;
                }
                if entity.read(cx).hwnd_raw == Some(target_hwnd) {
                    matched = Some(entity);
                    break;
                }
            }
            if let Some(target_view) = matched {
                self.transfer_tab_to_target(tab_id, target_view, None, window, cx);
                return;
            }
        }

        // 2. If still over the source window, require crossing the strip's
        //    tear-off hysteresis band before detaching so small slips inside
        //    the tab bar never spawn unwanted windows.
        if hit_hwnd.is_some() && hit_hwnd == self.hwnd_raw {
            let beyond = self.tab_strip_bounds.is_some_and(|strip| {
                super::tabs::tab_drop_beyond_strip(strip, release_pos, self.settings().top_tab_bar)
            });
            if !beyond {
                return;
            }
        }

        // 3. Dropped outside all Scintilla windows (or past tear-off band):
        //    detach into a new window at the cursor (no-op if only 1 tab).
        self.detach_tab_to_new_window(tab_id, drop_logical, cx);
    }

    pub(crate) fn update_sidebar_drag(&mut self, x: f32, window: &Window, cx: &mut Context<Self>) {
        const SIDEBAR_TIGHT_MIN: f32 = 152.0;
        const COLLAPSE_ARM_X: f32 = 118.0;
        const COLLAPSE_DISARM_X: f32 = 138.0;
        const PULL_OPEN_X: f32 = 118.0;

        let max_w = (f32::from(window.viewport_size().width) * 0.45).clamp(
            crate::session::SIDEBAR_WIDTH_MIN,
            crate::session::SIDEBAR_WIDTH_MAX,
        );

        match self.sidebar_drag.as_mut() {
            Some(SidebarDrag::Resize(rail)) => {
                let moving_left = x < rail.prev_x;
                rail.prev_x = x;
                let desired =
                    (rail.start_width + (x - rail.start_x)).clamp(SIDEBAR_TIGHT_MIN, max_w);
                if moving_left && x < COLLAPSE_ARM_X {
                    rail.armed_collapse = true;
                    self.sidebar_width = SIDEBAR_TIGHT_MIN;
                } else if x >= COLLAPSE_DISARM_X {
                    rail.armed_collapse = false;
                    self.sidebar_width = desired.max(crate::session::SIDEBAR_WIDTH_MIN);
                } else if rail.armed_collapse {
                    self.sidebar_width = SIDEBAR_TIGHT_MIN;
                } else {
                    self.sidebar_width = desired;
                }
                cx.notify();
            }
            Some(SidebarDrag::PullOpen) if x >= PULL_OPEN_X => {
                let width = x.clamp(crate::session::SIDEBAR_WIDTH_MIN, max_w);
                self.sidebar_collapsed = false;
                self.sidebar_width = width;
                self.sidebar_drag = Some(SidebarDrag::Resize(SidebarResizeDrag {
                    start_width: width,
                    start_x: x,
                    prev_x: x,
                    armed_collapse: false,
                }));
                self.update_settings(cx, |s| {
                    s.sidebar_collapsed = false;
                    s.sidebar_width = width;
                });
                cx.notify();
            }
            Some(SidebarDrag::PullOpen) | None => {}
        }
    }

    pub(crate) fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.sidebar_drag.take() else {
            return;
        };
        match drag {
            SidebarDrag::Resize(rail) => {
                if rail.armed_collapse {
                    let restored = rail.start_width.clamp(
                        crate::session::SIDEBAR_WIDTH_MIN,
                        crate::session::SIDEBAR_WIDTH_MAX,
                    );
                    self.sidebar_width = restored;
                    self.sidebar_collapsed = true;
                    self.update_settings(cx, |s| {
                        s.sidebar_width = restored;
                        s.sidebar_collapsed = true;
                    });
                } else {
                    let clamped = self.sidebar_width.clamp(
                        crate::session::SIDEBAR_WIDTH_MIN,
                        crate::session::SIDEBAR_WIDTH_MAX,
                    );
                    self.sidebar_width = clamped;
                    self.update_settings(cx, |s| s.sidebar_width = clamped);
                }
                cx.notify();
            }
            SidebarDrag::PullOpen => {
                cx.notify();
            }
        }
    }

    pub(crate) fn settings_scroll_handle_for(
        &self,
        target: SettingsScrollbarTarget,
    ) -> &gpui::ScrollHandle {
        match target {
            SettingsScrollbarTarget::SettingsPage => &self.settings_scroll_handle,
            SettingsScrollbarTarget::FontPopover => &self.font_list_scroll_handle,
            SettingsScrollbarTarget::LanguagePopover => &self.lang_list_scroll_handle,
        }
    }

    pub(crate) fn settings_scrollbar_metrics(
        &self,
        target: SettingsScrollbarTarget,
    ) -> Option<ScrollThumbMetrics> {
        let bounds = self.settings_scrollbar_bounds[target.idx()]?;
        let handle = self.settings_scroll_handle_for(target);
        let max_y = f32::from(handle.max_offset().y);
        let scroll_y = -f32::from(handle.offset().y);
        ScrollThumbMetrics::compute(bounds, max_y, scroll_y)
    }

    pub(crate) fn on_settings_scrollbar_hover(
        &mut self,
        target: SettingsScrollbarTarget,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let next = if hovered {
            Some(target)
        } else if self.settings_scrollbar_hover == Some(target) {
            None
        } else {
            return;
        };
        if self.settings_scrollbar_hover != next {
            self.settings_scrollbar_hover = next;
            cx.notify();
        }
    }

    pub(crate) fn on_settings_scrollbar_mouse_down(
        &mut self,
        target: SettingsScrollbarTarget,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(metrics) = self.settings_scrollbar_metrics(target) else {
            return;
        };
        cx.stop_propagation();
        self.settings_scrollbar_hover = Some(target);
        match metrics.hit_test(f32::from(event.position.y)) {
            ScrollbarHit::Thumb { grab_offset_px } => {
                self.settings_scrollbar_drag = Some(SettingsScrollbarDrag {
                    target,
                    grab_offset_px,
                });
            }
            ScrollbarHit::TrackAbove => {
                let handle = self.settings_scroll_handle_for(target);
                let cur = -f32::from(handle.offset().y);
                let next = metrics.scroll_y_for_page(cur, false);
                handle.set_offset(gpui::point(gpui::px(0.0), gpui::px(-next)));
            }
            ScrollbarHit::TrackBelow => {
                let handle = self.settings_scroll_handle_for(target);
                let cur = -f32::from(handle.offset().y);
                let next = metrics.scroll_y_for_page(cur, true);
                handle.set_offset(gpui::point(gpui::px(0.0), gpui::px(-next)));
            }
        }
        cx.notify();
    }

    pub(crate) fn apply_settings_scrollbar_drag(
        &mut self,
        drag: SettingsScrollbarDrag,
        pointer_y: gpui::Pixels,
        cx: &mut Context<Self>,
    ) {
        let Some(metrics) = self.settings_scrollbar_metrics(drag.target) else {
            return;
        };
        let next = metrics.scroll_y_for_drag(f32::from(pointer_y), drag.grab_offset_px);
        self.settings_scroll_handle_for(drag.target)
            .set_offset(gpui::point(gpui::px(0.0), gpui::px(-next)));
        cx.notify();
    }

    pub(crate) fn apply_font_size_from_slider_x(
        &mut self,
        pointer_x: gpui::Pixels,
        bounds: gpui::Bounds<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let w = f32::from(bounds.size.width).max(1.0);
        let ratio = ((f32::from(pointer_x - bounds.left())) / w).clamp(0.0, 1.0);
        let min = crate::session::FONT_SIZE_MIN;
        let max = crate::session::FONT_SIZE_MAX;
        let next = (min + ratio * (max - min)).round().clamp(min, max);
        if (self.settings().font_size - next).abs() > 0.01 {
            self.update_settings(cx, |s| s.font_size = next);
            self.reset_scroll_row_skip();
            self.clamp_scroll(Some(window), cx);
            cx.notify();
        }
    }

    pub(super) fn on_editor_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stage != Stage::Editor {
            return;
        }
        self.context_menu = None;
        self.tab_menu = None;
        if event.modifiers.control {
            let delta_y = match event.delta {
                ScrollDelta::Lines(p) => p.y,
                ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
            };
            if delta_y != 0.0 {
                let step = 0.05 * delta_y.signum();
                self.set_zoom(self.zoom + step, window, cx);
            }
            return;
        }
        let lh = self
            .layout
            .as_ref()
            .map(|l| f32::from(l.line_height))
            .unwrap_or_else(|| {
                (self.font_size_px() * crate::ui::editor::LINE_HEIGHT_FACTOR).max(1.0)
            })
            .max(1.0);
        // Preserve exact wheel/trackpad magnitudes in pixels (GPUI positive
        // delta = content moves down / scroll up, so negate for offset).
        let (dy_px, dx_px) = match event.delta {
            ScrollDelta::Lines(p) => (-p.y * lh, -p.x * 24.0),
            ScrollDelta::Pixels(p) => (-f32::from(p.y), -f32::from(p.x)),
        };
        if dy_px != 0.0 {
            self.scroll_by_pixels(dy_px, Some(window));
        }
        let wrap_on = self.settings().word_wrap;
        let max_scroll_x = self.layout.as_ref().and_then(|layout| {
            let tab = self.active_tab()?;
            if layout.tab_id != tab.id {
                return None;
            }
            let max_row_w = layout
                .rows
                .iter()
                .map(|r| f32::from(r.shaped.width()))
                .fold(0.0_f32, f32::max);
            let view_w = f32::from(layout.bounds.size.width);
            Some((max_row_w + 16.0 - view_w).max(0.0))
        });
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if dx_px != 0.0 && !wrap_on {
            let mut next = (tab.scroll_x + dx_px).max(0.0);
            if let Some(max_x) = max_scroll_x {
                next = next.min(max_x.max(tab.scroll_x));
            }
            tab.scroll_x = next;
        }
        self.mark_session_dirty();
        cx.notify();
    }
}

/// Query the physical screen cursor position and the root top-level OS window
/// handle directly beneath it (respecting OS Z-order).
#[cfg(windows)]
fn cursor_screen_hit() -> Option<(i32, i32, Option<isize>)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GetAncestor, GetCursorPos, WindowFromPoint,
    };

    let mut pt = POINT::default();
    // SAFETY: `GetCursorPos` writes to a stack-local POD `POINT`;
    // `WindowFromPoint` and `GetAncestor` are read-only queries against the
    // Win32 window manager and do not transfer ownership of any HWND.
    unsafe {
        GetCursorPos(&mut pt).ok()?;
        let child = WindowFromPoint(pt);
        let root_hwnd = if child.0.is_null() {
            None
        } else {
            let root = GetAncestor(child, GA_ROOT);
            let chosen = if root.0.is_null() { child } else { root };
            Some(chosen.0 as isize)
        };
        Some((pt.x, pt.y, root_hwnd))
    }
}

#[cfg(not(windows))]
fn cursor_screen_hit() -> Option<(i32, i32, Option<isize>)> {
    None
}
