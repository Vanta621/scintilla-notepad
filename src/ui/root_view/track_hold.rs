//! The button held on a scrollbar track: page once, wait, then keep paging
//! until the thumb reaches the pointer, as a Windows scrollbar does.

use std::time::Duration;

use gpui::{Context, Pixels, Point, Task, Window};

use super::super::editor::{ScrollbarAxis, ScrollbarGeometry};
use super::{RootView, Stage};

/// Long enough that a click pages once.
pub(crate) const TRACK_REPEAT_DELAY: Duration = Duration::from_millis(375);
pub(crate) const TRACK_REPEAT_INTERVAL: Duration = Duration::from_millis(50);

pub(crate) struct TrackHold {
    axis: ScrollbarAxis,
    /// Fixed at the press: a hold never turns round.
    forward: bool,
    pointer: Point<Pixels>,
    tab_id: u64,
    /// Dropping the hold drops this, which ends the repeat.
    _repeat: Task<()>,
}

impl RootView {
    pub(crate) fn press_scrollbar_track(
        &mut self,
        axis: ScrollbarAxis,
        bar: ScrollbarGeometry,
        pointer: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        let forward = !bar.is_before_thumb(axis, pointer);
        self.page_track(axis, bar, forward, window);
        let repeat = cx.spawn_in(window, async move |view, cx| {
            cx.background_executor().timer(TRACK_REPEAT_DELAY).await;
            // An update that fails means the window closed: nothing to page.
            while let Ok(true) =
                view.update_in(cx, |view, window, cx| view.repeat_track_page(window, cx))
            {
                cx.background_executor().timer(TRACK_REPEAT_INTERVAL).await;
            }
        });
        self.track_hold = Some(TrackHold {
            axis,
            forward,
            pointer,
            tab_id,
            _repeat: repeat,
        });
    }

    /// Follow the pointer. Returns whether a track hold is running.
    pub(crate) fn move_track_hold(&mut self, pointer: Point<Pixels>) -> bool {
        match &mut self.track_hold {
            Some(hold) => {
                hold.pointer = pointer;
                true
            }
            None => false,
        }
    }

    /// One repeat. `false` ends the task.
    fn repeat_track_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(hold) = &self.track_hold else {
            return false;
        };
        let (axis, forward, pointer, tab_id) = (hold.axis, hold.forward, hold.pointer, hold.tab_id);
        let same_surface = self.stage == Stage::Editor
            && self.pending_confirm.is_none()
            && self.active_tab().is_some_and(|t| t.id == tab_id);
        if !same_surface {
            self.track_hold = None;
            return false;
        }
        let bar = self.layout.as_ref().and_then(|layout| match axis {
            ScrollbarAxis::Vertical => layout.v_scrollbar,
            ScrollbarAxis::Horizontal => layout.h_scrollbar,
        });
        // Once the thumb is under the pointer the hold stays armed, and
        // pages again if the pointer moves further on.
        if let Some(bar) = bar
            && bar.is_short_of(axis, pointer, forward)
        {
            self.page_track(axis, bar, forward, window);
            cx.notify();
        }
        true
    }

    /// Move one viewport, less an overlap, along `axis`.
    fn page_track(
        &mut self,
        axis: ScrollbarAxis,
        bar: ScrollbarGeometry,
        forward: bool,
        window: &mut Window,
    ) {
        let sign = if forward { 1.0 } else { -1.0 };
        match axis {
            ScrollbarAxis::Vertical => {
                let lh = self.layout.as_ref().map_or_else(
                    || (self.font_size_px() * crate::ui::editor::LINE_HEIGHT_FACTOR).max(1.0),
                    |layout| f32::from(layout.line_height),
                );
                let page = (bar.viewport_px - 2.0 * lh).max(lh);
                self.scroll_by_pixels(sign * page, Some(window));
            }
            ScrollbarAxis::Horizontal => {
                let page = (bar.viewport_px * 0.9).max(24.0);
                let max_x = (bar.total_px as f32 - bar.viewport_px).max(0.0);
                if let Some(tab) = self.active_tab_mut() {
                    tab.scroll_x = (tab.scroll_x + sign * page).clamp(0.0, max_x);
                }
            }
        }
        self.mark_session_dirty();
    }
}
