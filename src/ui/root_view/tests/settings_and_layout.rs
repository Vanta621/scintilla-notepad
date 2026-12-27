use super::*;
use gpui::px;

#[gpui::test]
fn top_tab_bar_setting_hides_sidebar(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.update_settings(cx, |s| s.top_tab_bar = true);
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let editor_x = cx.read_entity(&root, |view, _cx| {
        view.layout
            .as_ref()
            .map(|l| f32::from(l.bounds.origin.x))
            .unwrap_or(-1.0)
    });
    assert!(
        (0.0..100.0).contains(&editor_x),
        "editor must start near the left edge with the top tab bar, got x={editor_x}"
    );
}
#[gpui::test]
fn settings_save_failure_surfaces_in_the_banner(cx: &mut gpui::TestAppContext) {
    // A regular file where the config directory should be makes
    // save_settings fail deterministically; a read-only directory would
    // not stop a new file from being created on Windows.
    let dir = std::env::temp_dir().join(format!("scintilla-settings-fail-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create dir");
    let blocker = dir.join("not-a-dir");
    std::fs::write(&blocker, "x").expect("seed blocker file");
    let shared = crate::ui::Shared::new(
        crate::session::SessionStore::new(blocker),
        crate::session::Settings::default(),
        crate::session::RecentState::default(),
        None,
        None,
    );
    let spec = WindowSpec {
        tabs: vec![TabInit {
            path: None,
            text: Rope::new(),
            saved_text: Rope::new(),
            encoding: Encoding::Utf8,
            eol: LineEnding::Crlf,
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Crlf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 0,
        }],
        active: 0,
        sidebar_collapsed: false,
        zoom: 1.0,
        bounds: None,
        maximized: false,
        initial_error: None,
    };
    let (root, cx) = cx.add_window_view(|_window, cx| RootView::new(cx, shared, spec));
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            view.update_settings(cx, |s| s.font_size = 13.0);
        });
    });
    cx.run_until_parked();
    let banner = cx.read_entity(&root, |view, _cx| match &view.banner {
        Some(Banner::Error(message)) => Some(message.clone()),
        _ => None,
    });
    let banner = banner.expect("a settings-save failure must show the error banner");
    assert!(
        banner.contains("Could not save settings"),
        "banner: {banner}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn system_theme_follows_os_appearance(cx: &mut gpui::TestAppContext) {
    use crate::theme::{Palette, ThemeKind, ThemeStyle};
    let (root, cx) = setup_root_view(cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            {
                let mut s = crate::ui::lock_shared(&view.shared);
                s.settings.theme = ThemeKind::System;
            }
            // The test window starts Light; each switch recomputes.
            view.sync_system_appearance(gpui::WindowAppearance::Dark, cx);
            assert_eq!(
                view.palette,
                Palette::for_theme(ThemeStyle::System, ThemeKind::Dark)
            );
            view.sync_system_appearance(gpui::WindowAppearance::Light, cx);
            assert_eq!(
                view.palette,
                Palette::for_theme(ThemeStyle::System, ThemeKind::Light)
            );
            // An explicit mode ignores the OS switch.
            {
                let mut s = crate::ui::lock_shared(&view.shared);
                s.settings.theme = ThemeKind::Oled;
            }
            view.sync_system_appearance(gpui::WindowAppearance::Dark, cx);
            assert_eq!(
                view.palette,
                Palette::for_theme(ThemeStyle::System, ThemeKind::Light),
                "an explicit theme keeps its palette"
            );
        });
    });
}

#[test]
fn tab_bar_segments_follow_top_tab_setting() {
    use crate::ui::settings::tab_bar_buttons;
    assert_eq!(
        tab_bar_buttons(true),
        [("top", "Top", true), ("sidebar", "Sidebar", false)]
    );
    assert_eq!(
        tab_bar_buttons(false),
        [("top", "Top", false), ("sidebar", "Sidebar", true)]
    );
}

#[gpui::test]
fn toggle_sidebar_only_works_in_sidebar_mode(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            // In top-tab mode, Ctrl+B must be a no-op.
            view.update_settings(cx, |s| {
                s.top_tab_bar = true;
                s.sidebar_collapsed = true;
            });
            view.sidebar_collapsed = true;
            view.toggle_sidebar(cx);
            let settings = view.settings();
            assert!(settings.top_tab_bar, "Ctrl+B stays in top-tab mode");
            assert!(settings.sidebar_collapsed);
            assert!(view.sidebar_collapsed);

            // Switch to sidebar mode: Ctrl+B now collapses and expands it.
            view.update_settings(cx, |s| {
                s.top_tab_bar = false;
                s.sidebar_collapsed = false;
            });
            view.sidebar_collapsed = false;
            view.toggle_sidebar(cx);
            assert!(view.sidebar_collapsed);
            assert!(!view.settings().top_tab_bar);
            view.toggle_sidebar(cx);
            assert!(!view.sidebar_collapsed);
        });
    });
}

#[gpui::test]
fn family_popover_anchors_to_row_and_scrolls_selection(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    let families: Vec<String> = (0..80)
        .map(|i| {
            if i == 50 {
                "IBM Plex Mono".to_owned()
            } else {
                format!("Family {i:02}")
            }
        })
        .collect();
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            {
                let mut s = crate::ui::lock_shared(&view.shared);
                s.font_families = Some(families);
            }
            view.stage = Stage::Settings;
            view.settings_popover = Some(SettingsPopover::Font);
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (row_bounds, scrolled, offset_y) = cx.read_entity(&root, |view, _cx| {
        (
            view.font_family_row_bounds,
            view.font_popover_scrolled,
            view.font_list_scroll_handle.offset().y,
        )
    });
    assert!(
        row_bounds.is_some(),
        "the Family row must report its painted bounds"
    );
    assert!(scrolled, "the one-shot scroll runs when the popover opens");
    assert!(
        offset_y < px(0.0),
        "the selected family is scrolled into view, offset {offset_y:?}"
    );
}

#[test]
fn fresh_settings_default_to_top_tab_bar_and_gutter_off() {
    let s = crate::session::Settings::default();
    assert!(s.top_tab_bar, "fresh installs start in top-tab-bar mode");
    assert!(!s.line_numbers, "line numbers default off");
    assert!(
        !s.highlight_current_line,
        "current-line highlight defaults off"
    );
}

#[gpui::test]
fn line_numbers_reserve_gutter_and_always_on_top_toggles(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let base_x = cx.read_entity(&root, |view, _cx| {
        f32::from(view.layout.as_ref().expect("layout").bounds.origin.x)
    });
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.update_settings(cx, |s| {
                s.line_numbers = true;
                s.highlight_current_line = true;
            });
            view.toggle_always_on_top(window, cx);
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (gutter_x, on_top) = cx.read_entity(&root, |view, _cx| {
        (
            f32::from(view.layout.as_ref().expect("layout").bounds.origin.x),
            view.always_on_top,
        )
    });
    assert!(
        gutter_x > base_x + 20.0,
        "enabling line numbers must shift text bounds right: base={base_x}, with_gutter={gutter_x}"
    );
    assert!(on_top);
}

#[gpui::test]
fn overflowing_top_tab_bar_reports_horizontal_scroll_range(cx: &mut gpui::TestAppContext) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            for i in 0..16 {
                view.new_tab(cx);
                if let Some(tab) = view.active_tab_mut() {
                    tab.buffer.set_text(&format!("Long tab title number {i}"));
                }
            }
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let max_x = cx.read_entity(&root, |view, _cx| {
        f32::from(view.tabs_scroll_handle.max_offset().x)
    });
    assert!(
        max_x > 1.0,
        "many top-bar tabs must overflow horizontally so the scroll chevrons activate, got max_x={max_x}"
    );
}

#[test]
fn tooltip_mode_tiers_and_legacy_serde_default() {
    use crate::session::{Settings, TooltipMode};

    assert!(TooltipMode::Standard.shows_standard());
    assert!(!TooltipMode::Standard.shows_detailed());
    assert!(TooltipMode::Detailed.shows_standard());
    assert!(TooltipMode::Detailed.shows_detailed());
    assert!(!TooltipMode::Off.shows_standard());
    assert!(!TooltipMode::Off.shows_detailed());

    // Legacy settings.json without `tooltips` key must default cleanly to Standard.
    let parsed: Settings = serde_json::from_str("{}").expect("deserialize empty settings");
    assert_eq!(parsed.tooltips, TooltipMode::Standard);
}

#[test]
fn per_section_and_full_settings_reset_are_isolated_and_idempotent() {
    use crate::file_io::{Encoding, LineEnding};
    use crate::session::{OpenMode, Settings, TooltipMode};
    use crate::theme::{ThemeKind, ThemeStyle};

    let mut s = Settings::default();
    assert!(s.is_all_default());

    // Mutate one field per section.
    s.spellcheck = false;
    s.remember_session = false;
    s.open_mode = OpenMode::NewWindow;
    s.default_encoding = Encoding::Utf16Le;
    s.default_eol = LineEnding::Lf;
    s.line_numbers = true;
    s.top_tab_bar = false;
    s.font_size = 22.0;
    s.theme_style = ThemeStyle::Lagoon;
    s.theme = ThemeKind::Oled;
    s.tooltips = TooltipMode::Off;

    assert!(!s.is_all_default());
    assert!(!s.is_proofing_default());
    assert!(!s.is_session_default());
    assert!(!s.is_opening_default());
    assert!(!s.is_new_tab_default());
    assert!(!s.is_editing_default());
    assert!(!s.is_layout_default());
    assert!(!s.is_font_default());
    assert!(!s.is_appearance_default());

    // Resetting Font only resets Font, leaving Appearance and Editing intact.
    s.reset_font();
    assert!(s.is_font_default());
    assert!(!s.is_appearance_default());
    assert!(!s.is_editing_default());

    // Resetting all remaining sections restores full default equality.
    s.reset_proofing();
    s.reset_session();
    s.reset_opening();
    s.reset_new_tab();
    s.reset_editing();
    s.reset_layout();
    s.reset_appearance();
    assert!(s.is_all_default());
}

#[gpui::test]
fn font_family_popover_scroll_handle_overflows_for_scrollbar(cx: &mut gpui::TestAppContext) {
    use crate::ui::settings::scrollbar::{SettingsScrollbarDrag, SettingsScrollbarTarget};

    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            crate::ui::lock_shared(&view.shared).font_families =
                Some((0..40).map(|i| format!("Test Font {i:02}")).collect());
            view.stage = Stage::Settings;
            view.settings_popover = Some(SettingsPopover::Font);
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (max_y, bounds, metrics) = cx.read_entity(&root, |view, _cx| {
        (
            f32::from(view.font_list_scroll_handle.max_offset().y),
            view.settings_scrollbar_bounds[SettingsScrollbarTarget::FontPopover.idx()],
            view.settings_scrollbar_metrics(SettingsScrollbarTarget::FontPopover),
        )
    });
    assert!(
        max_y > 1.0,
        "font popover with 40 families must report vertical overflow for its scrollbar, got max_y={max_y}"
    );
    let bounds = bounds.expect("font popover scrollbar must capture bounds on frame 1");
    assert!(
        f32::from(bounds.size.height) <= 280.5,
        "font popover scrollbar must fit within 280px max_h without margin overflow, got {:?}",
        bounds.size.height
    );
    let m = metrics.expect("font popover scrollbar metrics must be available on frame 1");

    // Dragging the thumb from its center to track top and track bottom must
    // reach exact 0.0 and max_y without snapping.
    let grab_offset = m.thumb_h * 0.5;
    let drag = SettingsScrollbarDrag {
        target: SettingsScrollbarTarget::FontPopover,
        grab_offset_px: grab_offset,
    };
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            view.apply_settings_scrollbar_drag(
                drag,
                px(m.track_top + m.travel_px + grab_offset),
                cx,
            );
        });
    });
    let at_bottom = cx.read_entity(&root, |view, _cx| {
        -f32::from(view.font_list_scroll_handle.offset().y)
    });
    assert!(
        (at_bottom - max_y).abs() < 0.5,
        "dragging thumb to bottom must reach exact max_y={max_y}, got {at_bottom}"
    );
    cx.update(|_window, cx| {
        root.update(cx, |view, cx| {
            view.apply_settings_scrollbar_drag(drag, px(m.track_top + grab_offset), cx);
        });
    });
    let at_top = cx.read_entity(&root, |view, _cx| {
        -f32::from(view.font_list_scroll_handle.offset().y)
    });
    assert!(
        at_top.abs() < 0.5,
        "dragging thumb to top must reach 0.0, got {at_top}"
    );

    // Closing the popover clears stale scrollbar bounds on the next draw.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.settings_popover = None;
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let cleared = cx.read_entity(&root, |view, _cx| {
        view.settings_scrollbar_bounds[SettingsScrollbarTarget::FontPopover.idx()]
    });
    assert!(
        cleared.is_none(),
        "closing the Font popover must clear its cached scrollbar bounds"
    );
}

#[gpui::test]
fn settings_page_scrollbar_tracks_overflow_and_drags(cx: &mut gpui::TestAppContext) {
    use crate::ui::settings::scrollbar::SettingsScrollbarTarget;
    use gpui::{Modifiers, MouseButton, point};

    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.stage = Stage::Settings;
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let (bounds, m) = cx.read_entity(&root, |view, _cx| {
        (
            view.settings_scrollbar_bounds[SettingsScrollbarTarget::SettingsPage.idx()],
            view.settings_scrollbar_metrics(SettingsScrollbarTarget::SettingsPage),
        )
    });
    let bounds = bounds.expect("settings page scrollbar bounds");
    assert!(
        f32::from(bounds.top()) <= 34.0,
        "settings scrollbar must start flush beneath the 32px titlebar without a top gap, got top={:?}",
        bounds.top()
    );
    let m = m.expect("settings page must expose live scrollbar metrics on frame 1");

    // Dispatch real GPUI mouse down on thumb center, drag down (including drifting
    // past the right window edge), across real draw frames, then mouse up.
    let grab_pt = point(
        bounds.left() + bounds.size.width * 0.5,
        px(m.thumb_top + m.thumb_h * 0.5),
    );
    cx.simulate_mouse_down(grab_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let drag_state = cx.read_entity(&root, |view, _cx| view.settings_scrollbar_drag);
    assert!(
        drag_state.is_some(),
        "real MouseDown on SettingsPage thumb must arm settings_scrollbar_drag (bounds={bounds:?}, grab_pt={grab_pt:?})"
    );
    let move_pt = point(
        bounds.right() + px(25.0),
        px(m.track_top + m.travel_px * 0.5 + m.thumb_h * 0.5),
    );
    cx.simulate_mouse_move(move_pt, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let scrolled = cx.read_entity(&root, |view, _cx| {
        -f32::from(view.settings_scroll_handle.offset().y)
    });
    assert!(
        (scrolled - m.max_scroll_y * 0.5).abs() < 1.0,
        "real MouseMove drag on SettingsPage scrollbar (even drifted right of window) must scroll to midpoint ({}), got {scrolled}",
        m.max_scroll_y * 0.5
    );
    cx.simulate_mouse_up(move_pt, MouseButton::Left, Modifiers::default());
    assert!(
        cx.read_entity(&root, |view, _cx| view.settings_scrollbar_drag.is_none()),
        "MouseUp must clear drag state"
    );
}

#[gpui::test]
fn font_popover_scrollbar_drags_with_real_mouse_events(cx: &mut gpui::TestAppContext) {
    use crate::ui::settings::scrollbar::SettingsScrollbarTarget;
    use gpui::{Modifiers, MouseButton, point};

    let (root, cx) = setup_root_view(cx);
    // Frame 1: open Settings first so `font_family_row_bounds` is populated,
    // matching real user interaction before clicking the Family row.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            crate::ui::lock_shared(&view.shared).font_families =
                Some((0..60).map(|i| format!("Test Font {i:02}")).collect());
            view.stage = Stage::Settings;
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    // Frame 2: open the Font popover anchored at its real row bounds.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.settings_popover = Some(SettingsPopover::Font);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    let (bounds, m) = cx.read_entity(&root, |view, _cx| {
        (
            view.settings_scrollbar_bounds[SettingsScrollbarTarget::FontPopover.idx()],
            view.settings_scrollbar_metrics(SettingsScrollbarTarget::FontPopover),
        )
    });
    let bounds = bounds.expect("font popover scrollbar bounds");
    let m = m.expect("font popover scrollbar metrics");

    // Drag inside the occluded popover (where `popover_panel.occlude()` blocks `root`).
    let grab_pt = point(
        bounds.left() + bounds.size.width * 0.5,
        px(m.thumb_top + m.thumb_h * 0.5),
    );
    cx.simulate_mouse_down(grab_pt, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        cx.read_entity(&root, |view, _cx| view.settings_scrollbar_drag.is_some()),
        "real MouseDown on FontPopover thumb must arm settings_scrollbar_drag"
    );
    let inside_move = point(
        grab_pt.x - px(40.0),
        px(m.track_top + m.travel_px * 0.5 + m.thumb_h * 0.5),
    );
    cx.simulate_mouse_move(inside_move, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let mid_scrolled = cx.read_entity(&root, |view, _cx| {
        -f32::from(view.font_list_scroll_handle.offset().y)
    });
    assert!(
        (mid_scrolled - m.max_scroll_y * 0.5).abs() < 2.0,
        "dragging inside occluded FontPopover must scroll to 50% ({}), got {mid_scrolled}",
        m.max_scroll_y * 0.5
    );

    // Continue dragging outside the popover to the right, then release.
    let outside_move = point(
        bounds.right() + px(40.0),
        px(m.track_top + m.travel_px * 0.75 + m.thumb_h * 0.5),
    );
    cx.simulate_mouse_move(outside_move, Some(MouseButton::Left), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let far_scrolled = cx.read_entity(&root, |view, _cx| {
        -f32::from(view.font_list_scroll_handle.offset().y)
    });
    assert!(
        (far_scrolled - m.max_scroll_y * 0.75).abs() < 2.0,
        "dragging outside FontPopover must still scroll to 75% ({}), got {far_scrolled}",
        m.max_scroll_y * 0.75
    );
    cx.simulate_mouse_up(outside_move, MouseButton::Left, Modifiers::default());
    let (drag_cleared, still_open) = cx.read_entity(&root, |view, _cx| {
        (
            view.settings_scrollbar_drag.is_none(),
            view.settings_popover == Some(SettingsPopover::Font),
        )
    });
    assert!(
        drag_cleared,
        "MouseUp outside popover must clear drag state"
    );
    assert!(
        still_open,
        "releasing scrollbar drag outside popover must keep popover open"
    );
}

#[gpui::test]
fn dictionary_language_row_stays_mounted_when_spellcheck_is_disabled(
    cx: &mut gpui::TestAppContext,
) {
    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.stage = Stage::Settings;
            view.update_settings(cx, |s| s.spellcheck = true);
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let bounds_on = cx
        .read_entity(&root, |view, _cx| view.spell_language_row_bounds)
        .expect("Dictionary language row bounds must be recorded when spellcheck is on");

    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.spell_language_row_bounds = None;
            view.update_settings(cx, |s| s.spellcheck = false);
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let bounds_off = cx
        .read_entity(&root, |view, _cx| view.spell_language_row_bounds)
        .expect("Dictionary language row must stay mounted when spellcheck is off");
    assert!(
        (f32::from(bounds_on.top()) - f32::from(bounds_off.top())).abs() < 0.5,
        "toggling Spell Check must not shift Dictionary language row vertically: on={:?}, off={:?}",
        bounds_on.top(),
        bounds_off.top()
    );
}

#[gpui::test]
fn font_size_slider_matches_unified_min_and_max_bounds(cx: &mut gpui::TestAppContext) {
    use crate::session::{FONT_SIZE_MAX, FONT_SIZE_MIN};

    let (root, cx) = setup_root_view(cx);
    let bounds = gpui::Bounds::new(
        gpui::point(px(100.0), px(200.0)),
        gpui::size(px(200.0), px(28.0)),
    );
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.apply_font_size_from_slider_x(bounds.left(), bounds, window, cx);
            assert_eq!(view.settings().font_size, FONT_SIZE_MIN);
            view.apply_font_size_from_slider_x(bounds.right(), bounds, window, cx);
            assert_eq!(view.settings().font_size, FONT_SIZE_MAX);
        });
    });
}

#[gpui::test]
fn middle_click_on_settings_starts_autoscroll_scrolls_and_dismisses(cx: &mut gpui::TestAppContext) {
    use crate::ui::root_view::AutoscrollTarget;
    use gpui::{Modifiers, MouseButton, point};

    let (root, cx) = setup_root_view(cx);
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.stage = Stage::Settings;
            view.tick(window, cx);
        });
        window.draw(cx).clear(cx);
    });
    let anchor = point(px(400.0), px(300.0));

    // Middle-click inside Settings scroll pane engages vertical autoscroll.
    cx.simulate_mouse_down(anchor, MouseButton::Middle, Modifiers::default());
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.map(|s| s.target)),
        Some(AutoscrollTarget::Settings),
        "middle-click on Settings pane must start Settings autoscroll"
    );
    // Releasing inside deadzone keeps click-to-lock active.
    cx.simulate_mouse_up(anchor, MouseButton::Middle, Modifiers::default());
    assert!(cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_some()));

    // Moving cursor below anchor and stepping frames scrolls `#settings-scroll`.
    let below = point(anchor.x, anchor.y + px(140.0));
    cx.simulate_mouse_move(below, None, Modifiers::default());
    for _ in 0..16 {
        cx.update(|window, cx| {
            let ran = window.simulate_next_frame(cx);
            assert!(ran > 0, "Settings autoscroll must schedule next frames");
        });
    }
    let scrolled = cx.read_entity(&root, |view, _cx| {
        -f32::from(view.settings_scroll_handle.offset().y)
    });
    assert!(
        scrolled > 10.0,
        "moving below middle-click anchor must scroll Settings downward, got {scrolled}"
    );

    // Clicking dismisses autoscroll cleanly.
    cx.simulate_mouse_down(below, MouseButton::Left, Modifiers::default());
    assert!(cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_none()));

    // Middle-clicking inside OR outside an open popover must NOT engage Settings autoscroll.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            crate::ui::lock_shared(&view.shared).font_families =
                Some((0..40).map(|i| format!("Test Font {i:02}")).collect());
            view.settings_popover = Some(SettingsPopover::Font);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    if let Some(sb) = cx.read_entity(&root, |view, _cx| {
        view.settings_scrollbar_bounds
            [crate::ui::settings::scrollbar::SettingsScrollbarTarget::FontPopover.idx()]
    }) {
        let inside_popover = point(sb.left() - px(40.0), sb.top() + px(40.0));
        cx.simulate_mouse_down(inside_popover, MouseButton::Middle, Modifiers::default());
        assert!(
            cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_none()),
            "middle-click inside open popover must not engage Settings autoscroll"
        );
    }
    cx.simulate_mouse_down(anchor, MouseButton::Middle, Modifiers::default());
    assert!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.is_none()),
        "middle-click dismissing an open popover must not also engage Settings autoscroll"
    );
    cx.simulate_mouse_up(anchor, MouseButton::Middle, Modifiers::default());

    // Left-click outside a popover, release, then immediately middle-click at
    // the exact same pixel: stale overlay_out_close must not swallow it.
    cx.update(|window, cx| {
        root.update(cx, |view, cx| {
            view.settings_popover = Some(SettingsPopover::Font);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_mouse_down(anchor, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(anchor, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(anchor, MouseButton::Middle, Modifiers::default());
    assert_eq!(
        cx.read_entity(&root, |view, _cx| view.middle_autoscroll.map(|s| s.target)),
        Some(AutoscrollTarget::Settings),
        "immediate motionless middle-click after left-click popover dismiss must start autoscroll"
    );
    cx.simulate_mouse_up(anchor, MouseButton::Middle, Modifiers::default());
}
