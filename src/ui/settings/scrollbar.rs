//! Reusable live-painted vertical scrollbar for Settings surfaces
//! (the Settings scroll pane, Font Family popover, and Dictionary
//! language popover).
//!
//! Geometry is read directly from `ScrollHandle::max_offset()` and
//! `ScrollHandle::offset()` at paint time (after the sibling scroll
//! container's `prepaint` has already updated both), so the thumb is
//! visible and accurately positioned on frame 1 with zero layout shift.

use gpui::{
    Bounds, Context, Corners, DispatchPhase, Div, InteractiveElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, ScrollHandle, Stateful, Styled, canvas,
    div, fill, point, prelude::*, px,
};

use crate::theme::Palette;

use super::super::root_view::{RootView, Stage};

/// Reserved gutter width for every Settings vertical scrollbar.
pub(crate) const SETTINGS_SCROLLBAR_GUTTER_PX: f32 = 12.0;
const TRACK_INSET_Y_PX: f32 = 4.0;
const MIN_THUMB_H_PX: f32 = 24.0;
const THUMB_REST_W_PX: f32 = 4.0;
const THUMB_ACTIVE_W_PX: f32 = 6.0;
const PAGE_OVERLAP_FACTOR: f32 = 0.85;

/// Identifies which Settings scrollable surface owns a scrollbar interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsScrollbarTarget {
    SettingsPage,
    FontPopover,
    LanguagePopover,
}

impl SettingsScrollbarTarget {
    pub const COUNT: usize = 3;

    pub const fn idx(self) -> usize {
        match self {
            Self::SettingsPage => 0,
            Self::FontPopover => 1,
            Self::LanguagePopover => 2,
        }
    }

    pub const fn element_id(self) -> &'static str {
        match self {
            Self::SettingsPage => "settings-page-scrollbar",
            Self::FontPopover => "font-popover-scrollbar",
            Self::LanguagePopover => "lang-popover-scrollbar",
        }
    }
}

/// Active thumb drag state for a Settings scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsScrollbarDrag {
    pub target: SettingsScrollbarTarget,
    /// Offset from the thumb's top edge to the pointer when grabbed,
    /// preserved across motion so grabbing never snaps the thumb.
    pub grab_offset_px: f32,
}

/// Result of hit-testing a pointer Y coordinate against a vertical scrollbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ScrollbarHit {
    Thumb { grab_offset_px: f32 },
    TrackAbove,
    TrackBelow,
}

/// Pure, window-independent scrollbar track and thumb geometry shared
/// between canvas painting and pointer hit-testing/dragging.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollThumbMetrics {
    pub track_top: f32,
    pub track_h: f32,
    pub thumb_top: f32,
    pub thumb_h: f32,
    pub travel_px: f32,
    pub max_scroll_y: f32,
    pub viewport_h: f32,
}

impl ScrollThumbMetrics {
    /// Compute vertical thumb geometry from painted track bounds and the
    /// `ScrollHandle`'s current `max_scroll_y` / `scroll_y` (both in positive
    /// downward pixels). Returns `None` when the container does not overflow.
    pub fn compute(track_bounds: Bounds<Pixels>, max_scroll_y: f32, scroll_y: f32) -> Option<Self> {
        if !max_scroll_y.is_finite() || max_scroll_y <= 1.0 {
            return None;
        }
        let viewport_h = f32::from(track_bounds.size.height);
        if !viewport_h.is_finite() || viewport_h <= 1.0 {
            return None;
        }
        let inset = TRACK_INSET_Y_PX.min(viewport_h * 0.25);
        let track_top = f32::from(track_bounds.top()) + inset;
        let track_h = (viewport_h - inset * 2.0).max(1.0);
        let total_h = viewport_h + max_scroll_y;
        let min_thumb = MIN_THUMB_H_PX.min(track_h);
        let thumb_h = ((viewport_h / total_h) * track_h).clamp(min_thumb, track_h);
        let travel_px = (track_h - thumb_h).max(0.0);
        let ratio = (scroll_y / max_scroll_y).clamp(0.0, 1.0);
        let thumb_top = track_top + ratio * travel_px;
        Some(Self {
            track_top,
            track_h,
            thumb_top,
            thumb_h,
            travel_px,
            max_scroll_y,
            viewport_h,
        })
    }

    pub fn hit_test(&self, pointer_y: f32) -> ScrollbarHit {
        if pointer_y >= self.thumb_top && pointer_y <= self.thumb_top + self.thumb_h {
            ScrollbarHit::Thumb {
                grab_offset_px: pointer_y - self.thumb_top,
            }
        } else if pointer_y < self.thumb_top {
            ScrollbarHit::TrackAbove
        } else {
            ScrollbarHit::TrackBelow
        }
    }

    /// Map a pointer Y coordinate during thumb drag back to a clamped
    /// positive scroll offset in `[0.0, max_scroll_y]`.
    pub fn scroll_y_for_drag(&self, pointer_y: f32, grab_offset_px: f32) -> f32 {
        if self.travel_px <= 0.0 {
            return 0.0;
        }
        let desired_top = pointer_y - grab_offset_px;
        let ratio = ((desired_top - self.track_top) / self.travel_px).clamp(0.0, 1.0);
        ratio * self.max_scroll_y
    }

    /// Compute the next clamped scroll offset for a track click above or
    /// below the thumb.
    pub fn scroll_y_for_page(&self, current_scroll_y: f32, page_down: bool) -> f32 {
        let step = (self.viewport_h * PAGE_OVERLAP_FACTOR).max(24.0);
        let delta = if page_down { step } else { -step };
        (current_scroll_y + delta).clamp(0.0, self.max_scroll_y)
    }
}

/// Fixed-gutter vertical scrollbar painted live during the paint pass from
/// `scroll_handle`. Keeps its 12 px width whether or not the list overflows
/// so content never jumps sideways.
pub(super) fn settings_vertical_scrollbar(
    target: SettingsScrollbarTarget,
    scroll_handle: ScrollHandle,
    hovered: bool,
    dragging: bool,
    palette: Palette,
    cx: &mut Context<RootView>,
) -> Stateful<Div> {
    let entity = cx.entity();
    div()
        .id(target.element_id())
        .relative()
        .flex_none()
        .w(px(SETTINGS_SCROLLBAR_GUTTER_PX))
        .self_stretch()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseDownEvent, _w, cx| {
                v.on_settings_scrollbar_mouse_down(target, e, cx);
            }),
        )
        .on_hover(cx.listener(move |v, is_hovered: &bool, _w, cx| {
            v.on_settings_scrollbar_hover(target, *is_hovered, cx);
        }))
        .child(
            canvas(
                |bounds, _w, _cx| bounds,
                move |bounds, _, window, cx| {
                    entity.update(cx, |v, _cx| {
                        v.settings_scrollbar_bounds[target.idx()] = Some(bounds);
                    });
                    // Register window-level Capture listeners for active drags so
                    // motion and release are never dropped behind `.occlude()`
                    // popovers (`HitboxBehavior::BlockMouse`) or when the pointer
                    // drifts past the window edge while Win32 holds mouse capture.
                    let move_entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let active = move_entity.read(cx).settings_scrollbar_drag;
                        let Some(drag) = active.filter(|d| d.target == target) else {
                            return;
                        };
                        move_entity.update(cx, |v, cx| {
                            if v.stage != Stage::Settings
                                || event.pressed_button != Some(MouseButton::Left)
                            {
                                v.settings_scrollbar_drag = None;
                                cx.notify();
                                return;
                            }
                            v.apply_settings_scrollbar_drag(drag, event.position.y, cx);
                        });
                    });
                    let up_entity = entity.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
                        if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                            return;
                        }
                        let active = up_entity.read(cx).settings_scrollbar_drag;
                        if active.is_some_and(|d| d.target == target) {
                            up_entity.update(cx, |v, cx| {
                                v.settings_scrollbar_drag = None;
                                cx.notify();
                            });
                        }
                    });
                    let max_y = f32::from(scroll_handle.max_offset().y);
                    let scroll_y = -f32::from(scroll_handle.offset().y);
                    let Some(metrics) = ScrollThumbMetrics::compute(bounds, max_y, scroll_y) else {
                        return;
                    };
                    if hovered || dragging {
                        let rail_bounds = Bounds::new(
                            point(bounds.left() + px(2.0), px(metrics.track_top)),
                            gpui::size(px(SETTINGS_SCROLLBAR_GUTTER_PX - 4.0), px(metrics.track_h)),
                        );
                        window.paint_quad(
                            fill(
                                rail_bounds,
                                palette.border.opacity(if dragging { 0.35 } else { 0.22 }),
                            )
                            .corner_radii(Corners::all(px(4.0))),
                        );
                    }
                    let (thumb_w, thumb_color) = if dragging {
                        (THUMB_ACTIVE_W_PX, palette.accent)
                    } else if hovered {
                        (THUMB_ACTIVE_W_PX, palette.text_dim.opacity(0.68))
                    } else {
                        (THUMB_REST_W_PX, palette.text_dim.opacity(0.32))
                    };
                    let thumb_x =
                        f32::from(bounds.left()) + (SETTINGS_SCROLLBAR_GUTTER_PX - thumb_w) * 0.5;
                    let thumb_bounds = Bounds::new(
                        point(px(thumb_x), px(metrics.thumb_top)),
                        gpui::size(px(thumb_w), px(metrics.thumb_h)),
                    );
                    window.paint_quad(
                        fill(thumb_bounds, thumb_color)
                            .corner_radii(Corners::all(px(thumb_w * 0.5))),
                    );
                },
            )
            .absolute()
            .inset_0(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bounds(top: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(
            point(px(300.0), px(top)),
            gpui::size(px(SETTINGS_SCROLLBAR_GUTTER_PX), px(height)),
        )
    }

    #[test]
    fn non_overflowing_list_returns_no_thumb_metrics() {
        let bounds = sample_bounds(100.0, 280.0);
        assert!(ScrollThumbMetrics::compute(bounds, 0.0, 0.0).is_none());
        assert!(ScrollThumbMetrics::compute(bounds, 0.9, 0.0).is_none());
        assert!(ScrollThumbMetrics::compute(bounds, f32::NAN, 0.0).is_none());
    }

    #[test]
    fn thumb_drag_preserves_grab_offset_and_reaches_exact_endpoints() {
        let bounds = sample_bounds(50.0, 280.0);
        let max_scroll = 1400.0;
        let m = ScrollThumbMetrics::compute(bounds, max_scroll, 350.0).expect("overflows");

        // Grabbing near the middle of the thumb must produce zero jump at the grab point.
        let grab_y = m.thumb_top + m.thumb_h * 0.4;
        let hit = m.hit_test(grab_y);
        let ScrollbarHit::Thumb { grab_offset_px } = hit else {
            panic!("expected Thumb hit, got {hit:?}");
        };
        let at_grab = m.scroll_y_for_drag(grab_y, grab_offset_px);
        assert!(
            (at_grab - 350.0).abs() < 0.01,
            "grabbing thumb must not jump scroll offset: got {at_grab}"
        );

        // Dragging so the thumb reaches track top / bottom hits exact 0.0 and max_scroll.
        let at_top = m.scroll_y_for_drag(m.track_top + grab_offset_px, grab_offset_px);
        assert_eq!(at_top, 0.0);
        let at_bottom =
            m.scroll_y_for_drag(m.track_top + m.travel_px + grab_offset_px, grab_offset_px);
        assert!(
            (at_bottom - max_scroll).abs() < 0.01,
            "dragging thumb to bottom must reach exact max_scroll: got {at_bottom}"
        );
    }

    #[test]
    fn track_clicks_detect_above_below_and_page_within_bounds() {
        let bounds = sample_bounds(20.0, 200.0);
        let max_scroll = 800.0;
        let m = ScrollThumbMetrics::compute(bounds, max_scroll, 400.0).expect("overflows");

        assert_eq!(m.hit_test(m.track_top + 1.0), ScrollbarHit::TrackAbove);
        assert_eq!(
            m.hit_test(m.track_top + m.track_h - 1.0),
            ScrollbarHit::TrackBelow
        );

        let paged_down = m.scroll_y_for_page(400.0, true);
        assert!((paged_down - 570.0).abs() < 0.01);
        let paged_up = m.scroll_y_for_page(50.0, false);
        assert_eq!(paged_up, 0.0);
        let paged_end = m.scroll_y_for_page(750.0, true);
        assert_eq!(paged_end, max_scroll);
    }

    #[test]
    fn very_long_lists_clamp_thumb_to_minimum_height() {
        let bounds = sample_bounds(0.0, 280.0);
        let m = ScrollThumbMetrics::compute(bounds, 50_000.0, 0.0).expect("overflows");
        assert!(
            (m.thumb_h - MIN_THUMB_H_PX).abs() < 0.01,
            "thumb must not shrink below {MIN_THUMB_H_PX}px, got {}",
            m.thumb_h
        );
    }
}
