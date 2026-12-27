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
    let max_y = cx.read_entity(&root, |view, _cx| {
        f32::from(view.font_list_scroll_handle.max_offset().y)
    });
    assert!(
        max_y > 1.0,
        "font popover with 40 families must report vertical overflow for its scrollbar, got max_y={max_y}"
    );
}
