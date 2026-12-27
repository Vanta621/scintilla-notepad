//! Editor canvas pointer (mouse click, drag-select, wheel/trackpad scroll) handlers.

use gpui::{
    Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta, ScrollEvent,
    Window,
};

use super::super::editor::ScrollbarAxis;
use super::super::root_view::{
    ContextMenu, RootView, ScrollbarDrag, SidebarDrag, SidebarResizeDrag, SpellTarget, Stage,
};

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
        self.pointer_pos = Some(event.position);
        let fh = self.focus_handle.clone();
        window.focus(&fh, cx);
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
                // Track click pages by viewport-minus-overlap. No drag
                // state is armed, so holding and moving after a track
                // click never converts into a thumb jump — only a
                // thumb grab drags (Windows Notepad behaviour).
                match axis {
                    ScrollbarAxis::Vertical => {
                        let lh = self
                            .layout
                            .as_ref()
                            .map(|l| f32::from(l.line_height))
                            .unwrap_or_else(|| {
                                (self.font_size_px() * crate::ui::editor::LINE_HEIGHT_FACTOR)
                                    .max(1.0)
                            });
                        let page = (bar.viewport_px - 2.0 * lh).max(lh);
                        let dy = if event.position.y < bar.thumb_bounds.top() {
                            -page
                        } else {
                            page
                        };
                        self.scroll_by_pixels(dy, Some(window));
                    }
                    ScrollbarAxis::Horizontal => {
                        let page = (bar.viewport_px * 0.9).max(24.0);
                        let dx = if event.position.x < bar.thumb_bounds.left() {
                            -page
                        } else {
                            page
                        };
                        if let Some(tab) = self.active_tab_mut() {
                            let max_x = (bar.total_px - bar.viewport_px).max(0.0);
                            tab.scroll_x = (tab.scroll_x + dx).clamp(0.0, max_x);
                        }
                    }
                }
                self.mark_session_dirty();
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

    pub(super) fn on_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer_pos = Some(event.position);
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
        if !self.is_selecting {
            let allow_hover = self.open_menu.is_none()
                && self.context_menu.is_none()
                && self.pending_confirm.is_none();
            let next_hover = if allow_hover {
                self.layout
                    .as_ref()
                    .and_then(|l| l.hit_scrollbar(event.position).map(|(axis, ..)| axis))
            } else {
                None
            };
            if self.scrollbar_hover != next_hover {
                self.scrollbar_hover = next_hover;
                cx.notify();
            }
            return;
        }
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

    pub(super) fn on_root_mouse_up(
        &mut self,
        _e: &MouseUpEvent,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer_pos = None;
        self.is_selecting = false;
        self.drag_word = None;
        if self.font_size_dragging {
            self.font_size_dragging = false;
            cx.notify();
        }
        if self.sidebar_drag.is_some() {
            self.finish_sidebar_drag(cx);
        }
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
        }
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

    pub(crate) fn apply_font_size_from_slider_x(
        &mut self,
        pointer_x: gpui::Pixels,
        bounds: gpui::Bounds<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let w = f32::from(bounds.size.width).max(1.0);
        let ratio = ((f32::from(pointer_x - bounds.left())) / w).clamp(0.0, 1.0);
        let next = (8.0 + ratio * (72.0 - 8.0)).round().clamp(6.0, 72.0);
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
        if self.context_menu.is_some() {
            self.context_menu = None;
        }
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
