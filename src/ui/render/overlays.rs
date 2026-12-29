//! Editor canvas host, find/replace/go-to overlays, and save-confirm modal.

use std::path::PathBuf;

use gpui::{
    Context, Div, Entity, InteractiveElement, MouseButton, ParentElement, SharedString, Stateful,
    Styled, Window, deferred, div, prelude::*, px, svg,
};

use super::super::editor::EditorElement;
use super::super::root_view::{ContextMenu, MenuKind, RootView};
use super::super::text_field::TextField;
use super::tabs::GEAR_SVG;

pub(super) fn clone_context_menu(menu: &ContextMenu) -> ContextMenu {
    ContextMenu {
        pos: menu.pos,
        suggestions: menu.suggestions.clone(),
        spell_target: menu.spell_target,
        word: menu.word.clone(),
        misspelled: menu.misspelled,
        issue_kind: menu.issue_kind,
        issue_action: menu.issue_action,
        spell_only: menu.spell_only,
    }
}

impl RootView {
    /// What the confirm dialog asks: always about one tab.
    pub(crate) fn confirm_message(&self, tab_id: u64) -> String {
        let name = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.display_name())
            .unwrap_or_default();
        format!("Save changes to {name}?")
    }

    pub(super) fn render_confirm_dialog(
        &mut self,
        tab_id: u64,
        cx: &mut Context<Self>,
    ) -> gpui::Deferred {
        let palette = self.palette;
        let message = self.confirm_message(tab_id);
        let save_btn = div()
            .id("confirm-save")
            .debug_selector(|| "confirm-save".to_owned())
            .px_3()
            .py_1()
            .rounded_md()
            .bg(palette.accent)
            .border_1()
            .border_color(palette.accent)
            .text_color(palette.bg)
            .cursor_pointer()
            .child("Save")
            .on_click(cx.listener(|v, _e, _w, cx| v.confirm_save(cx)));
        let dont_save_btn = div()
            .id("confirm-dont-save")
            .debug_selector(|| "confirm-dont-save".to_owned())
            .px_3()
            .py_1()
            .rounded_md()
            .bg(palette.card)
            .border_1()
            .border_color(palette.danger)
            .text_color(palette.danger)
            .cursor_pointer()
            .hover(|s| s.bg(palette.menu))
            .child("Don't Save")
            .on_click(cx.listener(|v, _e, w, cx| v.confirm_dont_save(w, cx)));
        let cancel_btn = div()
            .id("confirm-cancel")
            .debug_selector(|| "confirm-cancel".to_owned())
            .px_3()
            .py_1()
            .rounded_md()
            .bg(palette.card)
            .border_1()
            .border_color(palette.border)
            .text_color(palette.text)
            .cursor_pointer()
            .hover(|s| s.bg(palette.menu))
            .child("Cancel")
            .on_click(cx.listener(|v, _e, w, cx| {
                if v.cancel_confirm(cx) {
                    cx.stop_propagation();
                    v.restore_editor_focus(w, cx);
                }
            }));
        let card = div()
            .key_context("ConfirmDialog")
            .track_focus(&self.confirm_focus)
            .on_action(cx.listener(Self::act_confirm_save))
            .flex()
            .flex_col()
            .gap_3()
            .w(px(420.0))
            .p_4()
            .rounded_md()
            .bg(palette.menu)
            .border_1()
            .border_color(palette.border)
            .shadow_lg()
            .child(div().text_size(px(15.0)).child("Save changes?"))
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_dim)
                    // A very long file name stays inside the card.
                    .overflow_hidden()
                    .child(message),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(save_btn)
                    .child(dont_save_btn)
                    .child(cancel_btn),
            );
        deferred(
            div()
                .size_full()
                .absolute()
                .top_0()
                .left_0()
                .bg(gpui::black().opacity(0.5))
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .child(card),
        )
        .priority(4)
    }

    pub(super) fn render_editor_stage(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let mut stage = div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .bg(palette.bg);

        if self.sidebar_collapsed && !self.settings().top_tab_bar {
            stage = stage.child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .child(self.sidebar_toggle_button(cx))
                    .child(self.menu_button("File", MenuKind::File, window, cx))
                    .child(self.menu_button("Edit", MenuKind::Edit, window, cx))
                    .child(self.menu_button("View", MenuKind::View, window, cx))
                    .child(
                        div()
                            .id("collapsed-settings-btn")
                            .flex_none()
                            .w(px(26.0))
                            .h(px(26.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .cursor_pointer()
                            .group("collapsed-settings-btn")
                            .child(
                                div().flex_none().child(
                                    svg()
                                        .data(GEAR_SVG)
                                        .size(px(14.0))
                                        .text_color(palette.text_dim)
                                        .group_hover("collapsed-settings-btn", |s| {
                                            s.text_color(palette.text)
                                        }),
                                ),
                            )
                            .hover(|s| s.bg(palette.card))
                            .on_click(cx.listener(|v, _e, window, cx| v.open_settings(window, cx))),
                    ),
            );
        }

        let editor = div()
            .id("editor-surface")
            .key_context("Editor")
            .track_focus(&self.focus_handle)
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .cursor(
                if self.scrollbar_hover.is_some() || self.scrollbar_drag.is_some() {
                    gpui::CursorStyle::Arrow
                } else {
                    gpui::CursorStyle::IBeam
                },
            )
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_editor_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_editor_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_editor_mouse_down))
            .on_scroll(cx.listener(Self::on_editor_scroll))
            .on_drop::<gpui::ExternalPaths>(cx.listener(
                |v: &mut RootView, paths: &gpui::ExternalPaths, window, cx| {
                    let files: Vec<PathBuf> = paths.0.iter().cloned().collect();
                    v.handle_external_paths(files, window, cx);
                },
            ))
            .font_family(SharedString::from(self.settings().font_family))
            .text_size(px(self.font_size_px()))
            .line_height(px(
                self.font_size_px() * crate::ui::editor::LINE_HEIGHT_FACTOR
            ))
            .child(EditorElement { view: cx.entity() });
        stage = stage.child(editor);

        if self.find_open || self.replace_open {
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .right(px(16.0))
                    .child(self.render_find_overlay(window, cx)),
            );
        }
        if self.goto_open {
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .right(px(16.0))
                    .child(self.render_goto_overlay(cx)),
            );
        }
        stage
    }

    fn render_find_overlay(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let find_focused = self
            .find_field
            .read(cx)
            .focus_handle_clone()
            .is_focused(window);
        let replace_focused = self
            .replace_field
            .read(cx)
            .focus_handle_clone()
            .is_focused(window);
        let live_query = self.find_field.read(cx).text();
        let regex_invalid = crate::search::validate_query(&live_query, &self.find_opts).is_err();
        let match_count = self
            .active_tab()
            .filter(|_| !live_query.is_empty() && !regex_invalid)
            .map(|t| t.find_matches.len())
            .unwrap_or(0);
        let has_matches = match_count > 0;
        let can_replace = has_matches && self.replace_all_job.is_none();

        let (counter, counter_color) = if regex_invalid {
            ("Invalid regex".to_owned(), palette.danger)
        } else {
            let text = match (self.find_progress(), self.active_tab()) {
                (Some(progress), _) => progress.to_owned(),
                (None, Some(tab)) if !self.find_cached_query.is_empty() => {
                    if tab.find_matches.is_empty() {
                        "No results".to_owned()
                    } else {
                        let cur = tab.find_current.map(|i| i + 1).unwrap_or(0);
                        format!("{} of {}", cur, tab.find_matches.len())
                    }
                }
                _ => String::new(),
            };
            (text, palette.text_dim)
        };

        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .w(px(396.0))
            .p(px(10.0))
            .rounded(px(10.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::ui::tooltip::popover_shadow())
            .block_mouse_except_scroll()
            .on_mouse_down_out(cx.listener(|v, _e: &gpui::MouseDownEvent, w, cx| {
                v.close_find(w, cx);
            }));

        let tooltips = self.settings().tooltips;
        let find_actions = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(find_icon_button(
                "find-prev",
                "\u{2191}",
                "Previous match",
                Some("Shift+F3"),
                has_matches,
                tooltips,
                palette,
                cx,
                |v, w, cx| v.find_step(false, w, cx),
            ))
            .child(find_icon_button(
                "find-next",
                "\u{2193}",
                "Next match",
                Some("F3"),
                has_matches,
                tooltips,
                palette,
                cx,
                |v, w, cx| v.find_step(true, w, cx),
            ))
            .child(find_icon_button(
                "find-close",
                "\u{00d7}",
                "Close",
                Some("Esc"),
                true,
                tooltips,
                palette,
                cx,
                |v, w, cx| v.close_find(w, cx),
            ));

        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .w_full()
            .child(field_wrap_with_badge(
                "find-field-wrap",
                "find-clear",
                self.find_field.clone(),
                None,
                regex_invalid,
                find_focused,
                tooltips,
                palette,
                cx,
            ));
        if !counter.is_empty() {
            row = row.child(
                div()
                    .flex_none()
                    .min_w(px(42.0))
                    .text_right()
                    .text_size(px(11.0))
                    .text_color(counter_color)
                    .child(counter),
            );
        }
        row = row.child(find_actions);
        col = col.child(row);

        let opts = self.find_opts;
        let opts_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(toggle_chip(
                "opt-case",
                "Aa",
                "Case",
                "Match exact letter case",
                None,
                opts.case_sensitive,
                tooltips,
                palette,
                cx,
                |v, _w, cx| {
                    v.find_opts.case_sensitive = !v.find_opts.case_sensitive;
                    if let Some(t) = v.active_tab_mut() {
                        t.find_rev = u64::MAX;
                    }
                    cx.notify();
                },
            ))
            .child(toggle_chip(
                "opt-word",
                "W",
                "Word",
                "Match whole words only",
                None,
                opts.whole_word,
                tooltips,
                palette,
                cx,
                |v, _w, cx| {
                    v.find_opts.whole_word = !v.find_opts.whole_word;
                    if let Some(t) = v.active_tab_mut() {
                        t.find_rev = u64::MAX;
                    }
                    cx.notify();
                },
            ))
            .child(toggle_chip(
                "opt-regex",
                ".*",
                "Regex",
                "Use regular expressions",
                None,
                opts.use_regex,
                tooltips,
                palette,
                cx,
                |v, _w, cx| {
                    v.find_opts.use_regex = !v.find_opts.use_regex;
                    if let Some(t) = v.active_tab_mut() {
                        t.find_rev = u64::MAX;
                    }
                    cx.notify();
                },
            ))
            .child(toggle_chip(
                "opt-wrap",
                "\u{21bb}",
                "Wrap",
                "Wrap search around document ends",
                None,
                opts.wrap_around,
                tooltips,
                palette,
                cx,
                |v, _w, cx| {
                    v.find_opts.wrap_around = !v.find_opts.wrap_around;
                    cx.notify();
                },
            ))
            .child(div().flex_1())
            .child(toggle_chip(
                "find-toggle-replace",
                if self.replace_open {
                    "\u{25b4}"
                } else {
                    "\u{25be}"
                },
                "Replace",
                "Toggle replace bar",
                Some("Ctrl+H"),
                self.replace_open,
                tooltips,
                palette,
                cx,
                |v, _w, cx| {
                    v.replace_open = !v.replace_open;
                    cx.notify();
                },
            ));
        col = col.child(opts_row);

        if self.replace_open {
            let replace_actions = div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    action_button(
                        "replace-one",
                        "Replace",
                        Some(px(58.0)),
                        can_replace,
                        palette,
                        cx,
                        |v, w, cx| v.replace_current(w, cx),
                    )
                    .when(self.settings().tooltips.shows_detailed(), |d| {
                        d.tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip("Replace current match", palette, cx)
                        })
                    }),
                )
                .child(
                    action_button(
                        "replace-all",
                        "All",
                        Some(px(36.0)),
                        can_replace,
                        palette,
                        cx,
                        |v, w, cx| v.replace_all_active(w, cx),
                    )
                    .when(self.settings().tooltips.shows_detailed(), |d| {
                        d.tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip("Replace all matches", palette, cx)
                        })
                    }),
                );
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(palette.border.opacity(0.7))
                    .child(field_wrap_with_badge(
                        "replace-field-wrap",
                        "replace-clear",
                        self.replace_field.clone(),
                        None,
                        false,
                        replace_focused,
                        tooltips,
                        palette,
                        cx,
                    ))
                    .child(replace_actions),
            );
        }

        col
    }

    fn render_goto_overlay(&mut self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let (current, total) = match self.active_tab() {
            Some(tab) => (
                tab.buffer.line_of_char_pub(tab.buffer.cursor()) + 1,
                tab.buffer.line_count().max(1),
            ),
            None => (0, 0),
        };
        let field_text = self.goto_field.read(cx).text();
        let trimmed = field_text.trim();
        let error: Option<String> = if trimmed.is_empty() {
            None
        } else {
            match trimmed.parse::<usize>() {
                Ok(n) if (1..=total).contains(&n) => None,
                Ok(n) => Some(format!("Line {n} does not exist (1-{total})")),
                Err(_) => Some("Enter a line number".to_owned()),
            }
        };
        let mut col = div()
            .px_3()
            .py_2()
            .rounded(px(10.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::ui::tooltip::popover_shadow())
            .block_mouse_except_scroll()
            .on_mouse_down_out(cx.listener(|v, _e: &gpui::MouseDownEvent, w, cx| {
                v.close_goto(w, cx);
            }))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.text_dim)
                    .child(format!("Go to line (currently {current} of {total}):")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id("goto-field-wrap")
                            .w(px(160.0))
                            .h(px(30.0))
                            .flex()
                            .items_center()
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(palette.menu)
                            .border_1()
                            .border_color(palette.border)
                            .child(self.goto_field.clone())
                            .child(if field_text.is_empty() {
                                div().id("goto-clear").flex_none().w(px(20.0)).h_full()
                            } else {
                                let goto_field = self.goto_field.clone();
                                div()
                                    .id("goto-clear")
                                    .flex_none()
                                    .w(px(20.0))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_dim)
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(palette.text))
                                    .child("\u{2715}")
                                    .on_click(cx.listener(move |_v, _e, w, cx| {
                                        goto_field.update(cx, |f, cx| f.clear(w, cx));
                                    }))
                            }),
                    )
                    .child(small_button(
                        "goto-step-up",
                        "\u{2191}",
                        palette,
                        cx,
                        |v, w, cx| v.goto_step(1, w, cx),
                    ))
                    .child(small_button(
                        "goto-step-down",
                        "\u{2193}",
                        palette,
                        cx,
                        |v, w, cx| v.goto_step(-1, w, cx),
                    ))
                    .child(small_button("goto-run", "Go", palette, cx, |v, w, cx| {
                        v.apply_goto(w, cx);
                        v.restore_editor_focus(w, cx);
                    }))
                    .child(small_button(
                        "goto-close",
                        "Close",
                        palette,
                        cx,
                        |v, w, cx| {
                            v.close_goto(w, cx);
                        },
                    )),
            );
        if let Some(error) = error {
            col = col.child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.danger)
                    .child(error),
            );
        }
        col
    }
}

/// Popover text-field frame: the field itself plus a clear (\u{00d7})
/// button that appears once the field has text (a same-width spacer
/// keeps layout stable while empty).
#[allow(clippy::too_many_arguments)]
fn field_wrap_with_badge(
    id: &'static str,
    clear_id: &'static str,
    field: Entity<TextField>,
    badge: Option<(String, gpui::Rgba)>,
    invalid: bool,
    focused: bool,
    tooltips: crate::session::TooltipMode,
    palette: crate::theme::Palette,
    cx: &mut Context<RootView>,
) -> Stateful<Div> {
    let clear_field = field.clone();
    let clear_btn = if field.read(cx).text().is_empty() {
        div().id(clear_id).flex_none().w(px(18.0)).h_full()
    } else {
        div()
            .id(clear_id)
            .flex_none()
            .w(px(18.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.0))
            .text_color(palette.text_dim)
            .cursor_pointer()
            .hover(|s| s.text_color(palette.text))
            .when(tooltips.shows_standard(), |d| {
                d.tooltip(move |_w, cx| crate::ui::tooltip::tip("Clear field", palette, cx))
            })
            .child("\u{00d7}")
            .on_click(cx.listener(move |_v, _e, w, cx| {
                clear_field.update(cx, |f, cx| f.clear(w, cx));
            }))
    };
    let mut wrap = div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(30.0))
        .flex()
        .items_center()
        .px(px(10.0))
        .rounded(px(6.0))
        .bg(palette.menu)
        .border_1()
        .border_color(if invalid {
            palette.danger
        } else if focused {
            palette.accent
        } else {
            palette.border
        })
        .text_size(px(13.0))
        .line_height(px(20.0))
        .child(field);
    if let Some((text, color)) = badge {
        wrap = wrap.child(
            div()
                .flex_none()
                .pr_1()
                .text_size(px(11.0))
                .text_color(color)
                .child(text),
        );
    }
    wrap.child(clear_btn)
}

fn action_button(
    id: &'static str,
    label: &str,
    width: Option<gpui::Pixels>,
    enabled: bool,
    palette: crate::theme::Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let mut btn = div()
        .id(id)
        .flex_none()
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(if enabled {
            palette.border
        } else {
            palette.border.opacity(0.5)
        })
        .text_size(px(12.0))
        .child(label.to_owned());
    if let Some(w) = width {
        btn = btn.w(w);
    } else {
        btn = btn.px_2();
    }
    if enabled {
        btn.bg(palette.card)
            .text_color(palette.text)
            .cursor_pointer()
            .hover(|s| s.bg(palette.active_card).border_color(palette.accent))
            .on_click(cx.listener(move |v, _e, w, cx| f(v, w, cx)))
    } else {
        btn.bg(palette.bg)
            .text_color(palette.text_dim.opacity(0.45))
    }
}

pub(super) fn small_button(
    id: &'static str,
    label: &str,
    palette: crate::theme::Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(palette.card)
        .border_1()
        .border_color(palette.border)
        .cursor_pointer()
        .text_size(px(12.0))
        .hover(|s| s.bg(palette.active_card))
        .child(label.to_owned())
        .on_click(cx.listener(move |v, _e, w, cx| f(v, w, cx)))
}

#[allow(clippy::too_many_arguments)]
fn find_icon_button(
    id: &'static str,
    label: &str,
    tooltip_label: &'static str,
    shortcut: Option<&'static str>,
    enabled: bool,
    tooltips: crate::session::TooltipMode,
    palette: crate::theme::Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let show_tip = tooltips.shows_standard();
    let btn = div()
        .id(id)
        .flex_none()
        .w(px(26.0))
        .h(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .text_size(px(12.0))
        .when(show_tip, |d| {
            d.tooltip(move |_w, cx| match shortcut {
                Some(key) => crate::ui::tooltip::tip_key(tooltip_label, key, palette, cx),
                None => crate::ui::tooltip::tip(tooltip_label, palette, cx),
            })
        })
        .child(label.to_owned());
    if enabled {
        btn.text_color(palette.text_dim)
            .cursor_pointer()
            .hover(|s| s.bg(palette.card).text_color(palette.text))
            .on_click(cx.listener(move |v, _e, w, cx| f(v, w, cx)))
    } else {
        btn.text_color(palette.text_dim.opacity(0.35))
    }
}

#[allow(clippy::too_many_arguments)]
fn toggle_chip(
    id: &'static str,
    glyph: &str,
    word: &str,
    tooltip_label: &'static str,
    shortcut: Option<&'static str>,
    active: bool,
    tooltips: crate::session::TooltipMode,
    palette: crate::theme::Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let show_tip = tooltips.shows_standard();
    let mut d = div()
        .id(id)
        .flex_none()
        .h(px(24.0))
        .px(px(7.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .rounded(px(6.0))
        .border_1()
        .cursor_pointer()
        .text_size(px(11.0))
        .when(show_tip, |d| {
            d.tooltip(move |_w, cx| match shortcut {
                Some(key) => crate::ui::tooltip::tip_key(tooltip_label, key, palette, cx),
                None => crate::ui::tooltip::tip(tooltip_label, palette, cx),
            })
        });
    d = if active {
        d.bg(palette.active_card)
            .border_color(palette.accent)
            .text_color(palette.text)
    } else {
        d.border_color(gpui::rgba(0x00000000))
            .text_color(palette.text_dim)
            .hover(|s| {
                s.bg(palette.card)
                    .border_color(palette.border)
                    .text_color(palette.text)
            })
    };
    let glyph_color = if active {
        palette.accent
    } else {
        palette.text_dim
    };
    d.child(
        div()
            .flex_none()
            .text_color(glyph_color)
            .child(glyph.to_owned()),
    )
    .child(div().flex_none().child(word.to_owned()))
    .on_click(cx.listener(move |v, _e, w, cx| f(v, w, cx)))
}
