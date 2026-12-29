use std::time::Duration;

use super::super::track_hold::{TRACK_REPEAT_DELAY, TRACK_REPEAT_INTERVAL};
use super::*;
use crate::ui::editor::ScrollbarGeometry;
use gpui::{Modifiers, MouseButton, Pixels, Point, point, px};

type Root = gpui::Entity<RootView>;

fn long_document(cx: &mut gpui::TestAppContext) -> (Root, &mut gpui::VisualTestContext) {
    let text: String = (0..3_000).map(|i| format!("line {i}\n")).collect();
    let (root, cx) = setup_root_view_with_text(cx, text);
    draw_root(&root, cx);
    (root, cx)
}

fn bar(root: &Root, cx: &mut gpui::VisualTestContext) -> ScrollbarGeometry {
    cx.read_entity(root, |v, _| {
        v.layout
            .as_ref()
            .and_then(|l| l.v_scrollbar)
            .expect("a scrollbar")
    })
}

fn line(root: &Root, cx: &mut gpui::VisualTestContext) -> usize {
    cx.read_entity(root, |v, _| v.tabs[0].scroll_line)
}

/// A point in the scrollbar strip at height `y`.
fn strip(root: &Root, cx: &mut gpui::VisualTestContext, y: f32) -> Point<Pixels> {
    point(bar(root, cx).hit_bounds.right() - px(6.0), px(y))
}

fn halfway_down(root: &Root, cx: &mut gpui::VisualTestContext) -> Point<Pixels> {
    let geo = bar(root, cx);
    strip(root, cx, geo.track_start + geo.travel_px * 0.5)
}

fn press(cx: &mut gpui::VisualTestContext, at: Point<Pixels>) {
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
}

/// Let `time` pass in repeat-sized steps, painting between them as the
/// window would.
fn wait(root: &Root, cx: &mut gpui::VisualTestContext, time: Duration) {
    let mut left = time;
    while !left.is_zero() {
        let step = left.min(TRACK_REPEAT_INTERVAL);
        cx.executor().advance_clock(step);
        cx.run_until_parked();
        draw_root(root, cx);
        left -= step;
    }
}

const LONG_WAIT: Duration = Duration::from_secs(20);
const SOME_REPEATS: Duration = Duration::from_millis(700);

#[gpui::test]
fn a_held_track_pages_once_waits_then_repeats_up_to_the_pointer(cx: &mut gpui::TestAppContext) {
    let (root, cx) = long_document(cx);
    let at = halfway_down(&root, cx);
    press(cx, at);
    let first = line(&root, cx);
    assert!(first > 0, "the press pages at once");
    wait(&root, cx, TRACK_REPEAT_DELAY - Duration::from_millis(1));
    assert_eq!(line(&root, cx), first, "nothing before the delay");
    wait(&root, cx, TRACK_REPEAT_INTERVAL * 2);
    assert!(line(&root, cx) > first, "then it repeats");

    wait(&root, cx, LONG_WAIT);
    let stopped = line(&root, cx);
    let geo = bar(&root, cx);
    assert!(!geo.is_short_of(crate::ui::editor::ScrollbarAxis::Vertical, at, true));
    assert!(geo.thumb_bounds.top() <= at.y, "and did not run past it");
    wait(&root, cx, SOME_REPEATS);
    assert_eq!(line(&root, cx), stopped, "it stops under the pointer");

    // Still held: moving further on resumes.
    let lower = point(at.x, at.y + px(40.0));
    cx.simulate_mouse_move(lower, MouseButton::Left, Modifiers::default());
    wait(&root, cx, SOME_REPEATS);
    assert!(line(&root, cx) > stopped);
}

#[gpui::test]
fn releasing_the_button_away_from_the_track_ends_the_repeat(cx: &mut gpui::TestAppContext) {
    let (root, cx) = long_document(cx);
    let at = halfway_down(&root, cx);
    press(cx, at);
    wait(&root, cx, SOME_REPEATS);
    let away = point(px(200.0), at.y);
    cx.simulate_mouse_move(away, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(away, MouseButton::Left, Modifiers::default());
    let released = line(&root, cx);
    wait(&root, cx, SOME_REPEATS);
    assert_eq!(line(&root, cx), released);
    let selection = cx.read_entity(&root, |v, _| v.tabs[0].buffer.has_selection());
    assert!(!selection, "a hold never turns into a text selection");
}

#[gpui::test]
fn a_release_that_never_arrived_cannot_leave_the_track_stuck(cx: &mut gpui::TestAppContext) {
    let (root, cx) = long_document(cx);
    let at = halfway_down(&root, cx);
    press(cx, at);
    wait(&root, cx, SOME_REPEATS);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    let after = line(&root, cx);
    wait(&root, cx, SOME_REPEATS);
    assert_eq!(line(&root, cx), after);
}

#[gpui::test]
fn losing_the_window_ends_the_repeat(cx: &mut gpui::TestAppContext) {
    // A window opened the app's way, which watches for losing activation.
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(std::env::temp_dir()),
        crate::session::Settings::default(),
        crate::session::RecentState::default(),
        None,
        None,
    );
    let mut spec = RootView::fresh_untitled_spec(&shared, None);
    let text: String = (0..3_000).map(|i| format!("line {i}\n")).collect();
    spec.tabs[0].text = text.as_str().into();
    spec.tabs[0].saved_text = text.into();
    cx.update(|cx| open_app_window(cx, &shared, spec));
    cx.run_until_parked();
    let window = cx.windows()[0];
    let root = window
        .downcast::<RootView>()
        .expect("the app window")
        .root(cx)
        .expect("its view");
    let cx = &mut gpui::VisualTestContext::from_window(window, cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    draw_root(&root, cx);

    let at = halfway_down(&root, cx);
    press(cx, at);
    wait(&root, cx, SOME_REPEATS);
    cx.deactivate_window();
    let lost = line(&root, cx);
    wait(&root, cx, SOME_REPEATS);
    assert_eq!(line(&root, cx), lost);
}

#[gpui::test]
fn a_near_miss_grabs_the_thumb_and_shows_that_it_will(cx: &mut gpui::TestAppContext) {
    let (root, cx) = long_document(cx);
    cx.update(|_w, cx| root.update(cx, |v, _| v.tabs[0].scroll_line = 1_500));
    draw_root(&root, cx);
    let geo = bar(&root, cx);
    let bottom = f32::from(geo.thumb_bounds.bottom());
    let top = f32::from(geo.thumb_bounds.top());
    let resting = geo.thumb_bounds.size.width;

    for (y, grabbed) in [
        (top - 5.0, true),
        (bottom + 5.0, true),
        (top - 8.0, false),
        (bottom + 8.0, false),
    ] {
        let at = strip(&root, cx, y);
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw_root(&root, cx);
        let shown = bar(&root, cx).thumb_bounds.size.width;
        assert_eq!(shown > resting, grabbed, "highlight at {y}");

        press(cx, at);
        let dragging = cx.read_entity(&root, |v, _| v.scrollbar_drag.is_some());
        assert_eq!(dragging, grabbed, "press at {y}");
        if grabbed {
            assert_eq!(line(&root, cx), 1_500, "grabbing does not move it");
        }
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        cx.update(|_w, cx| root.update(cx, |v, _| v.tabs[0].scroll_line = 1_500));
        draw_root(&root, cx);
    }
}
