use super::*;

#[gpui::test]
fn last_window_bounds_uses_live_window_rect(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let shared = cx.read_entity(&root, |view, _cx| view.shared.clone());
    {
        let mut s = crate::ui::lock_shared(&shared);
        s.roots.push(root.downgrade());
    }
    cx.update(|_window, cx| {
        root.update(cx, |view, _cx| {
            view.bounds_rect = Some([10.0, 20.0, 800.0, 600.0]);
            view.maximized = true;
        });
        let (bounds, maximized) = super::window_open::last_window_bounds(&shared, cx);
        assert_eq!(
            bounds,
            Some(gpui::Bounds {
                origin: gpui::point(gpui::px(10.0), gpui::px(20.0)),
                size: gpui::size(gpui::px(800.0), gpui::px(600.0)),
            })
        );
        assert!(maximized);
    });
}

#[gpui::test]
fn last_window_bounds_uses_session_fallback_when_no_live_roots(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let shared = cx.read_entity(&root, |view, _cx| view.shared.clone());
    let expected = gpui::Bounds {
        origin: gpui::point(gpui::px(120.0), gpui::px(80.0)),
        size: gpui::size(gpui::px(960.0), gpui::px(720.0)),
    };
    {
        let mut s = crate::ui::lock_shared(&shared);
        s.roots.clear();
        s.fallback_bounds = Some((expected, true));
    }
    cx.update(|_window, cx| {
        let (bounds, maximized) = super::window_open::last_window_bounds(&shared, cx);
        assert_eq!(bounds, Some(expected));
        assert!(maximized);
    });
}

#[gpui::test]
fn seed_bounds_from_window_populates_rect_without_marking_dirty(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, _cx| {
            view.bounds_rect = None;
            view.session_dirty_at = None;
            view.seed_bounds_from_window(window);
            assert!(view.bounds_rect.is_some());
            assert!(view.session_dirty_at.is_none());
        });
    });
}

#[gpui::test]
fn fullscreen_capture_uses_gpui_restore_bounds(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        window.toggle_fullscreen();
        root.update(cx, |view, _cx| {
            view.bounds_rect = Some([1.0, 2.0, 3.0, 4.0]);
            view.maximized = true;
            view.seed_bounds_from_window(window);
            let expected = match window.window_bounds() {
                gpui::WindowBounds::Windowed(b)
                | gpui::WindowBounds::Maximized(b)
                | gpui::WindowBounds::Fullscreen(b) => [
                    f32::from(b.origin.x),
                    f32::from(b.origin.y),
                    f32::from(b.size.width),
                    f32::from(b.size.height),
                ],
            };
            assert_eq!(view.bounds_rect, Some(expected));
            assert!(
                !view.maximized,
                "fullscreen must not persist as a maximized placement"
            );
        });
    });
}

#[cfg(windows)]
#[test]
fn logical_client_bounds_matches_gpui_split_half_frame_offsets() {
    use super::session_tick::logical_client_bounds;

    // 16px total width frame, 39px total height frame (odd: split-half
    // gives 19px top offset), 2x display scale.
    assert_eq!(
        logical_client_bounds((100, 200, 500, 400), (484, 361), 2.0),
        Some([54.0, 109.5, 242.0, 180.5])
    );
    // Snap left-half geometry on a 1x display.
    assert_eq!(
        logical_client_bounds((0, 0, 960, 1040), (944, 1001), 1.0),
        Some([8.0, 19.0, 944.0, 1001.0])
    );
    // Degenerate or zero-sized client area never produces bounds.
    assert_eq!(logical_client_bounds((0, 0, 10, 10), (0, 5), 1.5), None);
    assert_eq!(logical_client_bounds((0, 0, 10, 10), (5, -1), 1.5), None);
    // Scale factor is clamped to 0.1, never divides by zero.
    assert_eq!(
        logical_client_bounds((0, 0, 200, 100), (180, 80), 0.0),
        Some([100.0, 100.0, 1800.0, 800.0])
    );
}
