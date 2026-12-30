use super::super::scroll::{
    step_pixel_scroll, vertical_scroll_for_ratio, wrap_toggle_scroll_target,
};
use super::*;
use crate::ui::editor::ScrollbarAxis;
use crate::ui::editor::ScrollbarGeometry;
use gpui::{point, px, size};

#[test]
fn pixel_scroll_steps_smoothly_without_quantization_jumps() {
    // 100 lines, 20px each, 200px viewport (10 visible rows).
    let counts = [1usize; 100];
    // Sub-row pixel scroll moves smoothly by exact pixels, not 3-row jumps.
    let (l, s, y) = step_pixel_scroll(100, 20.0, 200.0, 0, 0, 0.0, 7.0, |i| counts[i]);
    assert_eq!((l, s, y), (0, 0, 7.0));
    let (l, s, y) = step_pixel_scroll(100, 20.0, 200.0, l, s, y, 7.0, |i| counts[i]);
    assert_eq!((l, s, y), (0, 0, 14.0));
    let (l, s, y) = step_pixel_scroll(100, 20.0, 200.0, l, s, y, 7.0, |i| counts[i]);
    assert_eq!((l, s, y), (1, 0, 1.0));
    // Scrolling back up 7px smoothly returns to line 0, y = 14.0.
    let (l, s, y) = step_pixel_scroll(100, 20.0, 200.0, l, s, y, -7.0, |i| counts[i]);
    assert_eq!((l, s, y), (0, 0, 14.0));
}

#[test]
fn pixel_scroll_walks_wrapped_lines_up_and_down_smoothly() {
    // Line 0: 5 wrapped rows; Line 1: 4 wrapped rows; Line 2: 3 wrapped rows.
    let counts = [5usize, 4, 3, 2, 2, 2, 2, 2];
    // At (line 1, skip 0, y 0), scrolling up 1px lands at the BOTTOM of line 0
    // (skip 4, y 19), never jumping straight to (line 0, skip 0).
    let (l, s, y) = step_pixel_scroll(counts.len(), 20.0, 100.0, 1, 0, 0.0, -1.0, |i| counts[i]);
    assert_eq!((l, s, y), (0, 4, 19.0));
    // Scrolling up one full row from (line 1, skip 0, y 0) lands on (0, 4, 0).
    let (l, s, y) = step_pixel_scroll(counts.len(), 20.0, 100.0, 1, 0, 0.0, -20.0, |i| counts[i]);
    assert_eq!((l, s, y), (0, 4, 0.0));
    // Scrolling down across wrapped line 0 into line 1.
    let (l, s, y) = step_pixel_scroll(counts.len(), 20.0, 100.0, 0, 4, 5.0, 20.0, |i| counts[i]);
    assert_eq!((l, s, y), (1, 0, 5.0));
}

#[test]
fn pixel_scroll_allows_wrapped_docs_past_logical_line_count_minus_visible() {
    // 10 logical lines, each wrapping into 4 visual rows (40 visual rows = 800px),
    // viewport = 160px (8 visual rows). Old logical clamp `10 - 8 = 2` blocked lines 3..9;
    // true bottom is line 8, skip 0 (lines 8 and 9 = 8 visual rows = 160px).
    let counts = [4usize; 10];
    let (l, s, y) = step_pixel_scroll(10, 20.0, 160.0, 0, 0, 0.0, 10_000.0, |i| counts[i]);
    assert_eq!((l, s, y), (8, 0, 0.0));
    // Fractional viewport height (170px = 8.5 rows): true bottom keeps 170px filled.
    let (l, s, y) = step_pixel_scroll(10, 20.0, 170.0, 0, 0, 0.0, 10_000.0, |i| counts[i]);
    assert_eq!((l, s, y), (7, 3, 10.0));
    // Re-scrolling down at the bottom stays idempotent (zero jitter/snap-back).
    let next = step_pixel_scroll(10, 20.0, 170.0, l, s, y, 20.0, |i| counts[i]);
    assert_eq!(next, (7, 3, 10.0));
    // Short document that fits inside viewport stays pinned at (0, 0, 0).
    assert_eq!(
        step_pixel_scroll(2, 20.0, 200.0, 0, 0, 0.0, 60.0, |_| 1),
        (0, 0, 0.0)
    );
}

#[test]
fn scrollbar_hit_test_and_drag_preserves_grab_offset() {
    let geo = ScrollbarGeometry {
        thumb_bounds: Bounds::new(point(px(793.0), px(120.0)), size(px(4.0), px(40.0))),
        hit_bounds: Bounds::new(point(px(786.0), px(20.0)), size(px(26.0), px(200.0))),
        track_start: 20.0,
        thumb_len: 40.0,
        travel_px: 160.0,
        total_px: 1000.0,
        viewport_px: 200.0,
        exact_total_rows: Some(50),
        total_lines: 50,
    };

    // Outside the hit strip returns None.
    assert_eq!(
        geo.hit_test(ScrollbarAxis::Vertical, point(px(700.0), px(130.0))),
        None
    );

    // Grabbing inside the thumb (including horizontal padding margin) preserves exact grab offset.
    let (on_thumb, grab) = geo
        .hit_test(ScrollbarAxis::Vertical, point(px(805.0), px(132.0)))
        .expect("thumb hit");
    assert!(on_thumb);
    assert!((grab - 12.0).abs() < 0.01);

    // Moving 0 px from initial press keeps ratio identical (0.625 = (120 - 20) / 160).
    let same = geo.ratio_for_drag(ScrollbarAxis::Vertical, point(px(805.0), px(132.0)), grab);
    assert!((same - 0.625).abs() < 0.001);

    // Dragging to top/bottom clamps cleanly in 0.0..=1.0.
    assert_eq!(
        geo.ratio_for_drag(ScrollbarAxis::Vertical, point(px(805.0), px(-50.0)), grab),
        0.0
    );
    assert_eq!(
        geo.ratio_for_drag(ScrollbarAxis::Vertical, point(px(805.0), px(500.0)), grab),
        1.0
    );

    // Track click above thumb centers thumb under pointer.
    let (on_thumb, track_grab) = geo
        .hit_test(ScrollbarAxis::Vertical, point(px(790.0), px(60.0)))
        .expect("track hit");
    assert!(!on_thumb);
    assert!((track_grab - 20.0).abs() < 0.01);
    let jumped = geo.ratio_for_drag(
        ScrollbarAxis::Vertical,
        point(px(790.0), px(60.0)),
        track_grab,
    );
    assert!((jumped - ((60.0 - 20.0 - 20.0) / 160.0)).abs() < 0.001);
}

#[test]
fn scrollbar_ratio_maps_unwrapped_wrapped_and_large_docs() {
    // Unwrapped 100 lines * 20px = 2000px in 200px viewport -> max_scroll = 1800px.
    let (line, skip, y) =
        vertical_scroll_for_ratio(0.5, 100, 20.0, 200.0, 2000.0, Some(100), false, |_| 1);
    assert_eq!((line, skip, y), (45, 0, 0.0));
    let (line, skip, y) =
        vertical_scroll_for_ratio(1.0, 100, 20.0, 200.0, 2000.0, Some(100), false, |_| 1);
    assert_eq!((line, skip, y), (90, 0, 0.0));

    // Wrapped small doc: 10 logical lines * 4 visual rows * 20px = 800px, viewport 160px -> max_scroll 640px.
    let counts = [4usize; 10];
    let (line, skip, y) =
        vertical_scroll_for_ratio(0.5, 10, 20.0, 160.0, 800.0, Some(40), true, |i| counts[i]);
    // 0.5 * 640 = 320px = 16 visual rows = line 4, skip 0.
    assert_eq!((line, skip, y), (4, 0, 0.0));
    let (line, skip, y) =
        vertical_scroll_for_ratio(1.0, 10, 20.0, 160.0, 800.0, Some(40), true, |i| counts[i]);
    assert_eq!((line, skip, y), (8, 0, 0.0));

    // Large wrapped doc (> 500 lines, exact_total_rows = None) clamps bottom cleanly.
    let (line, skip, y) =
        vertical_scroll_for_ratio(1.0, 600, 20.0, 160.0, 12_000.0, None, true, |_| 4);
    assert_eq!((line, skip, y), (598, 0, 0.0));
}

/// A line height that is not exact in binary, as real ones are not.
const LINE_PX: f32 = 23.2;
const VIEW_PX: f32 = 800.0;

fn at_ratio(ratio: f32, lines: usize, wrap: bool, rows: usize) -> (usize, usize, f32) {
    vertical_scroll_for_ratio(
        ratio,
        lines,
        LINE_PX,
        VIEW_PX,
        lines as f64 * f64::from(LINE_PX),
        None,
        wrap,
        |_| rows,
    )
}

#[test]
fn a_wrapped_thumb_drag_is_as_exact_as_an_unwrapped_one() {
    for lines in [12_500_000, 100_000_000] {
        for ratio in [0.001, 0.25, 0.5, 0.75, 0.999_999] {
            let (flat, _, _) = at_ratio(ratio, lines, false, 1);
            let (wrapped, _, _) = at_ratio(ratio, lines, true, 1);
            // `f32` pixels are 256 apart at this size: eleven lines.
            assert!(
                flat.abs_diff(wrapped) <= 1,
                "{lines} lines at {ratio}: {flat} against {wrapped}"
            );
        }
    }
}

#[test]
fn a_wrapped_thumb_reaches_the_end_only_at_the_end() {
    for lines in [12_500_000, 100_000_000] {
        // Three rows a line: a screenful holds far fewer lines than rows.
        let (end, _, _) = at_ratio(1.0, lines, true, 3);
        let screen = lines - end;
        assert!((11..=13).contains(&screen), "{screen} lines on screen");
        let (near, _, _) = at_ratio(0.999_999, lines, true, 3);
        assert!(near < end, "{near} is not before {end}");
        let expected = (f64::from(0.999_999_f32) * (end as f64)) as usize;
        assert!(near.abs_diff(expected) <= 2, "{near} against {expected}");
    }
}

#[test]
fn wrap_toggle_preserves_subrow_offset_and_clamps_unwrapped_eof() {
    // Sub-row scroll at skip == 0 is preserved on wrap OFF (no downward snap).
    assert_eq!(
        wrap_toggle_scroll_target(100, 20.0, 200.0, 10, 0, 12.0, false),
        (10, 0, 12.0)
    );
    // Mid-wrapped-line skip resets cleanly to the start of the logical line.
    assert_eq!(
        wrap_toggle_scroll_target(100, 20.0, 200.0, 10, 3, 12.0, false),
        (10, 0, 0.0)
    );
    // Wrapped scroll past unwrapped EOF clamps cleanly to the last full viewport.
    assert_eq!(
        wrap_toggle_scroll_target(100, 20.0, 200.0, 93, 1, 5.0, false),
        (90, 0, 0.0)
    );
}

#[gpui::test]
fn ctrl_end_reveals_caret_in_long_document(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-end",
            crate::ui::DocEnd,
            Some("Editor"),
        )]);
    });
    let text: String = (0..200).map(|i| format!("line{i}\n")).collect();
    let (root, cx) = setup_root_view_with_text(cx, text);
    cx.update(|window, cx| {
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
    });
    cx.simulate_keystrokes("ctrl-end");
    let (caret_line, caret_top, viewport_h) = cx.read_entity(&root, |view, _cx| {
        let tab = &view.tabs[view.active];
        let caret_line = tab.buffer.line_of_char_pub(tab.buffer.cursor());
        let (lh, h) = view
            .layout
            .as_ref()
            .map(|l| (f32::from(l.line_height), f32::from(l.bounds.size.height)))
            .unwrap_or((0.0, 0.0));
        let caret_top = (caret_line - tab.scroll_line) as f32 * lh - tab.scroll_y_px;
        (caret_line, caret_top, h)
    });
    assert!(viewport_h > 0.0, "layout should be painted by now");
    assert!(
        caret_top < viewport_h && caret_top > -viewport_h,
        "caret line {caret_line} at top {caret_top}px must be inside viewport height {viewport_h}px"
    );
}

#[gpui::test]
fn delete_at_eof_clamps_scroll_without_blank_page(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            gpui::KeyBinding::new("ctrl-end", crate::ui::DocEnd, Some("Editor")),
            gpui::KeyBinding::new("backspace", crate::ui::Backspace, Some("Editor")),
        ]);
    });
    let text: String = (0..200).map(|i| format!("line{i}\n")).collect();
    let (root, cx) = setup_root_view_with_text(cx, text);
    cx.update(|window, cx| {
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
    });
    cx.simulate_keystrokes("ctrl-end");
    // Select from line 150 to EOF (the duplicated tail) and delete it.
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            let tab = &mut view.tabs[view.active];
            let start = tab.buffer.logical_lines(150, 1)[0].2;
            let len = tab.buffer.len_chars();
            tab.buffer.set_selection(start, len);
        });
    });
    cx.simulate_keystrokes("backspace");
    let (last_top, viewport_h) = cx.read_entity(&root, |view, _cx| {
        let tab = &view.tabs[view.active];
        let total = tab.buffer.line_count().max(1);
        let (lh, h) = view
            .layout
            .as_ref()
            .map(|l| (f32::from(l.line_height), f32::from(l.bounds.size.height)))
            .unwrap_or((0.0, 0.0));
        let last_top = ((total - 1 - tab.scroll_line) as f32) * lh - tab.scroll_y_px;
        (last_top, h)
    });
    assert!(viewport_h > 0.0, "layout should be painted by now");
    assert!(
        last_top >= -1.0 && last_top < viewport_h,
        "last line top {last_top}px must sit inside the viewport ({viewport_h}px), no blank page below"
    );
}

#[test]
fn drag_autoscroll_velocity_scales_smoothly_and_handles_diagonal_and_wrap() {
    use crate::ui::render::drag_autoscroll_velocity;

    // Realistic window chrome: 80 px top bar/tabs above editor, 32 px status bar below.
    let viewport = size(px(800.0), px(600.0));
    let bounds = Bounds::new(point(px(20.0), px(80.0)), size(px(760.0), px(488.0)));
    // Inside bounds: zero velocity.
    assert_eq!(
        drag_autoscroll_velocity(
            point(px(100.0), px(200.0)),
            bounds,
            viewport,
            20.0,
            false,
            0.0
        ),
        (0.0, 0.0)
    );
    // Past bottom & right simultaneously with wrap off: both axes non-zero.
    let (vx, vy) = drag_autoscroll_velocity(
        point(px(810.0), px(590.0)),
        bounds,
        viewport,
        20.0,
        false,
        0.0,
    );
    assert!(vx > 0.0 && vy > 0.0, "diagonal drag must scroll both axes");
    // Wrap on suppresses horizontal scroll while keeping vertical scroll.
    let (vx_wrap, vy_wrap) = drag_autoscroll_velocity(
        point(px(810.0), px(590.0)),
        bounds,
        viewport,
        20.0,
        true,
        0.0,
    );
    assert_eq!(vx_wrap, 0.0);
    assert_eq!(vy_wrap, vy);
    // Slamming to the bottom window edge (y = 600, 32 px runway) must match
    // slamming to the top window edge (y = 0, 80 px runway).
    let (_, vy_top_edge) =
        drag_autoscroll_velocity(point(px(100.0), px(0.0)), bounds, viewport, 20.0, true, 0.0);
    let (_, vy_bottom_edge) = drag_autoscroll_velocity(
        point(px(100.0), px(600.0)),
        bounds,
        viewport,
        20.0,
        true,
        0.0,
    );
    assert!(
        (vy_bottom_edge - vy_top_edge.abs()).abs() < 1.0,
        "bottom window edge ({vy_bottom_edge}) must match top window edge ({vy_top_edge})"
    );
    // Holding past the edge ramps speed smoothly over time and respects the cap.
    let (_, initial) = drag_autoscroll_velocity(
        point(px(100.0), px(595.0)),
        bounds,
        viewport,
        20.0,
        true,
        0.0,
    );
    let (_, held) = drag_autoscroll_velocity(
        point(px(100.0), px(595.0)),
        bounds,
        viewport,
        20.0,
        true,
        1.5,
    );
    let (_, capped) = drag_autoscroll_velocity(
        point(px(100.0), px(5000.0)),
        bounds,
        viewport,
        20.0,
        true,
        5.0,
    );
    assert!(held > initial * 2.0, "hold ramp: {initial} -> {held}");
    assert_eq!(capped, 14_000.0);
    // Above top edge and left of left edge produce negative velocities.
    let (vx_neg, vy_neg) =
        drag_autoscroll_velocity(point(px(5.0), px(10.0)), bounds, viewport, 20.0, false, 0.0);
    assert!(vx_neg < 0.0 && vy_neg < 0.0);
}

#[gpui::test]
fn drag_select_past_edge_autoscrolls_and_extends_selection(cx: &mut gpui::TestAppContext) {
    let text: String = (0..200)
        .map(|i| format!("line{i:03} sample text\n"))
        .collect();
    let (root, cx) = setup_root_view_with_text(cx, text);
    cx.update(|window, cx| {
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
    });
    let (origin_x, top_y, bottom_y) = cx.read_entity(&root, |view, _cx| {
        view.layout
            .as_ref()
            .map(|l| {
                (
                    f32::from(l.bounds.origin.x),
                    f32::from(l.bounds.top()),
                    f32::from(l.bounds.bottom()),
                )
            })
            .unwrap_or((0.0, 0.0, 0.0))
    });
    let before = cx.read_entity(&root, |view, _cx| view.tabs[view.active].scroll_line);
    let start = point(px(origin_x + 20.0), px(bottom_y - 10.0));
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    // 25px below the editor bounds (still inside window).
    let below = point(px(origin_x + 20.0), px(bottom_y + 25.0));
    cx.simulate_mouse_move(
        below,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    let (selecting, has_pointer, sel_at_exit) = cx.read_entity(&root, |view, _cx| {
        (
            view.is_selecting,
            view.pointer_pos.is_some(),
            view.tabs[view.active].buffer.selection(),
        )
    });
    assert!(selecting, "mouse down must start drag selection");
    assert!(has_pointer, "mouse move must record pointer position");

    // Step frames + redraw without moving the mouse: both scroll and the
    // selection end must advance together into newly scrolled lines.
    for _ in 0..8 {
        cx.update(|window, cx| {
            let ran = window.simulate_next_frame(cx);
            assert!(
                ran > 0,
                "holding a drag past the edge must keep scheduling autoscroll frames"
            );
            window.draw(cx).clear(cx);
        });
    }
    let (after, sel_after_down) = cx.read_entity(&root, |view, _cx| {
        let tab = &view.tabs[view.active];
        (tab.scroll_line, tab.buffer.selection())
    });
    assert!(
        after > before,
        "holding a drag below the viewport must auto-scroll ({before} -> {after})"
    );
    assert!(
        sel_after_down.1 > sel_at_exit.1,
        "drag auto-scroll must extend the selection into newly scrolled lines ({sel_at_exit:?} -> {sel_after_down:?})"
    );

    // Releasing while still outside the bounds must keep the extended selection
    // and stop the autoscroll loop cleanly.
    cx.simulate_mouse_up(below, gpui::MouseButton::Left, gpui::Modifiers::default());
    let (still_selecting, still_animating, sel_after_up) = cx.read_entity(&root, |view, _cx| {
        (
            view.is_selecting,
            view.drag_autoscroll_animating,
            view.tabs[view.active].buffer.selection(),
        )
    });
    assert!(!still_selecting);
    assert!(!still_animating);
    assert!(
        sel_after_up.1 >= sel_after_down.1,
        "mouse up outside bounds must not lose scrolled selection"
    );

    // Now drag upward past the top edge from the scrolled position: must scroll
    // back up and extend the selection backward toward BOF.
    let up_start = point(px(origin_x + 20.0), px(top_y + 30.0));
    cx.simulate_mouse_down(
        up_start,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    let above = point(px(origin_x + 20.0), px(top_y - 25.0));
    cx.simulate_mouse_move(
        above,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    let (scroll_before_up, sel_before_up) = cx.read_entity(&root, |view, _cx| {
        let tab = &view.tabs[view.active];
        (tab.scroll_line, tab.buffer.selection())
    });
    for _ in 0..8 {
        cx.update(|window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    let (scroll_after_up, sel_after_up) = cx.read_entity(&root, |view, _cx| {
        let tab = &view.tabs[view.active];
        (tab.scroll_line, tab.buffer.selection())
    });
    assert!(
        scroll_after_up < scroll_before_up,
        "holding a drag above the viewport must auto-scroll up ({scroll_before_up} -> {scroll_after_up})"
    );
    assert!(
        sel_after_up.0 < sel_before_up.0,
        "upward drag auto-scroll must extend selection backward ({sel_before_up:?} -> {sel_after_up:?})"
    );
    cx.simulate_mouse_up(above, gpui::MouseButton::Left, gpui::Modifiers::default());
}

#[gpui::test]
fn drag_select_autoscroll_reaches_eof_and_parks_without_spinning(cx: &mut gpui::TestAppContext) {
    let text: String = (0..60).map(|i| format!("row {i:02} end-check\n")).collect();
    let doc_len = text.chars().count();
    let (root, cx) = setup_root_view_with_text(cx, text);
    let (origin_x, bottom_y) = cx.read_entity(&root, |view, _cx| {
        view.layout
            .as_ref()
            .map(|l| (f32::from(l.bounds.origin.x), f32::from(l.bounds.bottom())))
            .unwrap_or((0.0, 0.0))
    });
    let start = point(px(origin_x + 12.0), px(bottom_y - 20.0));
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    let far_below = point(px(origin_x + 12.0), px(bottom_y + 200.0));
    cx.simulate_mouse_move(
        far_below,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    for _ in 0..80 {
        let animating = cx.read_entity(&root, |v, _| v.drag_autoscroll_animating);
        if !animating {
            break;
        }
        cx.update(|window, cx| {
            let _ = window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
    }
    let (sel, animating) = cx.read_entity(&root, |v, _| {
        (
            v.tabs[v.active].buffer.selection(),
            v.drag_autoscroll_animating,
        )
    });
    assert_eq!(
        sel.1, doc_len,
        "dragging past the bottom edge to EOF must select through the final char"
    );
    assert!(
        !animating,
        "once clamped at EOF with selection at doc end, autoscroll must stop scheduling idle frames"
    );
    cx.simulate_mouse_up(
        far_below,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
}

#[test]
fn caret_blink_phase_alternates_and_respects_steady_mode() {
    use crate::ui::editor::caret_blink_visible;
    use std::time::Duration;

    let p = Some(Duration::from_millis(530));
    assert!(caret_blink_visible(Duration::from_millis(0), p));
    assert!(caret_blink_visible(Duration::from_millis(529), p));
    assert!(!caret_blink_visible(Duration::from_millis(530), p));
    assert!(!caret_blink_visible(Duration::from_millis(1059), p));
    assert!(caret_blink_visible(Duration::from_millis(1060), p));
    // OS blink disabled (`None`): always visible.
    assert!(caret_blink_visible(Duration::from_millis(530), None));
    assert!(caret_blink_visible(Duration::from_millis(9999), None));
}

#[gpui::test]
fn focused_editor_caret_blinks_and_resets_solid_on_move(cx: &mut gpui::TestAppContext) {
    use std::time::{Duration, Instant};

    let (root, cx) = setup_root_view_with_text(cx, "hello world".to_owned());
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        let fh = root.read(cx).focus_handle.clone();
        window.focus(&fh, cx);
        root.update(cx, |v, cx| {
            v.caret_blink_period = Some(Duration::from_millis(500));
            v.tick(window, cx);
        });
    });
    assert!(cx.read_entity(&root, |v, _| v.caret_visible));

    // Simulate one half-period elapsing: caret hides on the next tick.
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.caret_blink_since = Instant::now() - Duration::from_millis(600);
            v.tick(window, cx);
        });
    });
    assert!(
        !cx.read_entity(&root, |v, _| v.caret_visible),
        "caret must blink off after one half-period"
    );

    // Moving the caret resets visibility immediately to solid on the next tick.
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.tabs[0].buffer.collapse(5);
            v.tick(window, cx);
        });
    });
    assert!(
        cx.read_entity(&root, |v, _| v.caret_visible),
        "caret movement must reset blink phase back to visible"
    );

    // Deactivating the window stops background blinking.
    cx.deactivate_window();
    cx.update(|window, cx| {
        root.update(cx, |v, cx| {
            v.caret_blink_since = Instant::now() - Duration::from_millis(600);
            v.tick(window, cx);
        });
    });
    assert!(
        cx.read_entity(&root, |v, _| v.caret_visible),
        "inactive background window must not toggle caret blink state"
    );
}

#[test]
fn middle_autoscroll_velocity_and_cursor_follow_deadzone_and_direction() {
    use crate::ui::render::{
        AUTOSCROLL_DEADZONE_PX, autoscroll_cursor_style, autoscroll_velocity_px_per_sec,
    };
    use gpui::CursorStyle;

    // Inside deadzone: zero velocity, neutral anchor cursor.
    assert_eq!(autoscroll_velocity_px_per_sec(0.0, 0.0, true), (0.0, 0.0));
    assert_eq!(
        autoscroll_velocity_px_per_sec(AUTOSCROLL_DEADZONE_PX, -AUTOSCROLL_DEADZONE_PX, true),
        (0.0, 0.0)
    );
    assert_eq!(
        autoscroll_cursor_style(5.0, 5.0, false),
        CursorStyle::ResizeUpDown
    );
    assert_eq!(
        autoscroll_cursor_style(5.0, 5.0, true),
        CursorStyle::Crosshair
    );

    // Beyond deadzone: horizontal suppressed when wrap is on, quadratic acceleration.
    let (vx_wrap, vy_wrap) = autoscroll_velocity_px_per_sec(80.0, 60.0, false);
    assert_eq!(vx_wrap, 0.0);
    assert!(vy_wrap > 0.0);
    assert_eq!(
        autoscroll_cursor_style(80.0, 60.0, false),
        CursorStyle::ResizeDown
    );
    assert_eq!(
        autoscroll_cursor_style(0.0, -60.0, true),
        CursorStyle::ResizeUp
    );
    assert_eq!(
        autoscroll_cursor_style(-80.0, 0.0, true),
        CursorStyle::ResizeLeft
    );
    assert_eq!(
        autoscroll_cursor_style(80.0, 0.0, true),
        CursorStyle::ResizeRight
    );
    assert_eq!(
        autoscroll_cursor_style(60.0, 60.0, true),
        CursorStyle::ResizeUpRightDownLeft
    );
    assert_eq!(
        autoscroll_cursor_style(60.0, -60.0, true),
        CursorStyle::ResizeUpLeftDownRight
    );

    // Quadratic growth: further away scrolls strictly faster, capped at 9000 px/s.
    let (_, slow) = autoscroll_velocity_px_per_sec(0.0, 30.0, true);
    let (_, fast) = autoscroll_velocity_px_per_sec(0.0, 120.0, true);
    let (_, capped) = autoscroll_velocity_px_per_sec(0.0, 2000.0, true);
    assert!(fast > slow * 5.0);
    assert_eq!(capped, 9000.0);
}

#[gpui::test]
fn middle_click_on_editor_starts_autoscroll_scrolls_and_dismisses(cx: &mut gpui::TestAppContext) {
    let long_doc: String = (0..180)
        .map(|i| format!("line {i:03} — middle click autoscroll verification text\n"))
        .collect();
    let (root, cx) = setup_root_view_with_text(cx, long_doc);

    let bounds = cx
        .read_entity(&root, |view, _cx| view.layout.as_ref().map(|l| l.bounds))
        .expect("editor layout must exist after draw");
    let anchor = point(
        bounds.left() + bounds.size.width * 0.5,
        bounds.top() + bounds.size.height * 0.5,
    );

    // 1. Middle-click down on editor-surface must engage autoscroll.
    cx.simulate_mouse_down(
        anchor,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    assert!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_some()),
        "middle-click on editor surface must start middle_autoscroll"
    );

    // 2. Release without dragging keeps click-to-lock active.
    cx.simulate_mouse_up(
        anchor,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    assert!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_some()),
        "middle-release inside deadzone must keep autoscroll locked"
    );

    // 3. Moving pointer well below the anchor and stepping frames scrolls the document.
    let before = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs[view.active].scroll_line,
            view.tabs[view.active].scroll_y_px,
        )
    });
    let below = point(anchor.x, anchor.y + px(140.0));
    cx.simulate_mouse_move(below, None, gpui::Modifiers::default());
    for _ in 0..16 {
        cx.update(|window, cx| {
            let ran = window.simulate_next_frame(cx);
            assert!(
                ran > 0,
                "autoscroll must keep scheduling next-frame callbacks"
            );
        });
    }
    let after = cx.read_entity(&root, |view, _cx| {
        (
            view.tabs[view.active].scroll_line,
            view.tabs[view.active].scroll_y_px,
        )
    });
    assert!(
        after.0 > before.0 || after.1 > before.1,
        "moving below middle-click anchor must scroll editor down ({before:?} -> {after:?})"
    );

    // 4. Clicking dismisses autoscroll cleanly.
    cx.simulate_mouse_down(below, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_none()),
        "clicking while autoscroll is active must dismiss it"
    );

    // 5. Hold-and-drag middle button past deadzone, then release, dismisses on release.
    cx.simulate_mouse_down(
        anchor,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        below,
        Some(gpui::MouseButton::Middle),
        gpui::Modifiers::default(),
    );
    assert!(
        cx.read_entity(&root, |view, _cx| {
            view.middle_autoscroll.is_some_and(|s| s.dragged)
        }),
        "dragging with middle button held past deadzone must mark dragged=true"
    );
    cx.simulate_mouse_up(below, gpui::MouseButton::Middle, gpui::Modifiers::default());
    assert!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_none()),
        "releasing middle button after hold-drag must end autoscroll"
    );
}

#[gpui::test]
fn scrollbar_drag_keeps_tracking_outside_window_bounds(cx: &mut gpui::TestAppContext) {
    let text: String = (0..5_000).map(|i| format!("line {i}\n")).collect();
    let (root, cx) = setup_root_view_with_text(cx, text);
    draw_root(&root, cx);

    let bar = cx.read_entity(&root, |v, _| {
        v.layout
            .as_ref()
            .and_then(|l| l.v_scrollbar)
            .expect("vertical scrollbar")
    });
    let grab_pt = point(bar.thumb_bounds.center().x, bar.thumb_bounds.center().y);
    cx.simulate_mouse_down(grab_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert!(cx.read_entity(&root, |v, _| v.scrollbar_drag.is_some()));

    // Drift 200 px outside the right edge of the window while pulling down:
    // `div().on_mouse_move` is not hovered out here, so window-level Capture
    // must keep driving the drag smoothly all the way to EOF and back to 0.
    let outside_x = bar.hit_bounds.right() + px(200.0);
    let below_window_y = px(bar.track_start + bar.travel_px + bar.thumb_len + 120.0);
    cx.simulate_mouse_move(
        point(outside_x, below_window_y),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    let at_bottom = cx.read_entity(&root, |v, _| v.tabs[0].scroll_line);
    assert!(
        at_bottom > 4_000,
        "dragging outside right/bottom window edge must still reach bottom (got line {at_bottom})"
    );

    // Pull back above the top edge while still 200 px outside the right edge.
    cx.simulate_mouse_move(
        point(outside_x, px(-120.0)),
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    let at_top = cx.read_entity(&root, |v, _| v.tabs[0].scroll_line);
    assert_eq!(
        at_top, 0,
        "dragging outside right/top window edge must still reach line 0"
    );

    cx.simulate_mouse_up(
        point(outside_x, px(-120.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert!(cx.read_entity(&root, |v, _| v.scrollbar_drag.is_none()));
}
