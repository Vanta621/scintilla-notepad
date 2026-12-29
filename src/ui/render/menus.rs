//! File/Edit/View menu bars, Recent Files submenu, and editor context menu.

use std::path::PathBuf;

use gpui::{
    Anchor, Context, Div, InteractiveElement, MouseButton, MouseDownEvent, MouseUpEvent,
    ParentElement, Stateful, Styled, Window, anchored, canvas, deferred, div, point, prelude::*,
    px,
};

use super::super::root_view::{
    ContextMenu, MenuKind, OverlayId, RootView, TabContextMenu, open_app_window,
};
use super::super::*;

impl RootView {
    pub(super) fn menu_button(
        &mut self,
        label: &str,
        kind: MenuKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let open = self.open_menu == Some(kind);
        let idx = kind.idx();
        let view_entity = cx.entity();
        let capture = canvas(
            |bounds, _window, _cx| bounds,
            move |bounds, _prepaint, _window, cx| {
                view_entity.update(cx, |v, _cx| {
                    v.menu_button_bounds[idx] = Some(bounds);
                });
            },
        )
        .absolute()
        .inset_0();
        let mut btn = div()
            .id(format!("menu-{label}"))
            .relative()
            .flex_none()
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .px_2()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(13.0))
            .hover(|s| s.bg(palette.card))
            .when(self.settings().tooltips.shows_detailed(), |d| {
                d.tooltip(move |_w, cx| {
                    let (tip_name, key) = match kind {
                        MenuKind::File => ("File menu", "Alt+F"),
                        MenuKind::Edit => ("Edit menu", "Alt+E"),
                        MenuKind::View => ("View menu", "Alt+V"),
                    };
                    crate::ui::tooltip::tip_key(tip_name, key, palette, cx)
                })
            })
            .on_mouse_move(cx.listener(move |v, _e, _w, cx| {
                if v.open_menu.is_some() && v.open_menu != Some(kind) {
                    v.open_menu = Some(kind);
                    v.recent_sub_open = false;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |v, e, _w, cx| {
                if v.overlay_click_consumed(OverlayId::Menu(kind), e) {
                    cx.notify();
                    return;
                }
                v.act_menu(kind, cx);
            }));
        btn = btn.child(capture);
        if open {
            let anchored_menu = match self.menu_button_bounds[idx] {
                Some(bounds) => anchored()
                    .attach(bounds, Anchor::BottomLeft)
                    .anchor(Anchor::TopLeft)
                    .offset(point(px(0.0), px(2.0)))
                    .snap_to_window_with_margin(px(8.0)),
                None => anchored()
                    .position(point(px(38.0), px(66.0)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0)),
            };
            btn = btn
                .bg(palette.card)
                .child(deferred(anchored_menu.child(self.menu_div(kind, window, cx))).priority(2));
        }
        btn.child(label.to_owned())
    }

    pub(super) fn menu_div(
        &mut self,
        kind: MenuKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let settings = self.settings();
        let mut menu = div()
            .flex()
            .flex_col()
            .min_w(px(230.0))
            .p_1()
            .rounded(px(8.0))
            .bg(palette.menu)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::ui::tooltip::popover_shadow())
            .text_size(px(13.0))
            .occlude()
            .on_mouse_down_out(cx.listener(move |v, e: &MouseDownEvent, _w, cx| {
                v.overlay_out_close = Some((OverlayId::Menu(kind), e.button, e.position));
                if !v.recent_sub_open {
                    v.open_menu = None;
                    v.recent_sub_open = false;
                    cx.notify();
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |v, _e: &MouseUpEvent, _w, cx| {
                    if v.overlay_out_close.is_some() {
                        v.open_menu = None;
                        v.recent_sub_open = false;
                        cx.notify();
                    }
                }),
            );

        let item = |menu: Div,
                    id: &'static str,
                    label: &str,
                    shortcut: &str,
                    cx: &mut Context<Self>,
                    f: fn(&mut RootView, &mut Window, &mut Context<Self>)|
         -> Div {
            menu.child(menu_row(
                id,
                label.to_owned(),
                shortcut.to_owned(),
                palette,
                cx,
                true,
                f,
            ))
        };
        let item_enabled = |menu: Div,
                            id: &'static str,
                            label: &str,
                            shortcut: &str,
                            enabled: bool,
                            cx: &mut Context<Self>,
                            f: fn(&mut RootView, &mut Window, &mut Context<Self>)|
         -> Div {
            menu.child(menu_row(
                id,
                label.to_owned(),
                shortcut.to_owned(),
                palette,
                cx,
                enabled,
                f,
            ))
        };
        let tab_state = self.active_tab();
        // Live focus is the source of truth for edit enablement:
        // a focused popover field contributes its own stats,
        // otherwise the document buffer does.
        let (has_selection, can_undo, can_redo, has_text) =
            if let Some(field) = self.focused_field(window, cx) {
                let f = field.read(cx);
                (
                    f.has_selection(),
                    f.can_undo(),
                    f.can_redo(),
                    !f.text().is_empty(),
                )
            } else {
                (
                    tab_state.is_some_and(|t| t.buffer.has_selection()),
                    tab_state.is_some_and(|t| t.buffer.can_undo()),
                    tab_state.is_some_and(|t| t.buffer.can_redo()),
                    tab_state.is_some_and(|t| !t.buffer.is_empty()),
                )
            };
        let has_query = !self.find_field.read(cx).text().is_empty();
        // Only the Edit menu shows Paste. A focused text field pastes from
        // the system clipboard, not from the in-app document copy.
        let has_clipboard = kind == MenuKind::Edit
            && if self.focused_field(window, cx).is_some() {
                self.clipboard().os_has_pasteable()
            } else {
                self.clipboard().paste_available()
            };

        match kind {
            MenuKind::File => {
                menu = item(menu, "mi-new-tab", "New Tab", "Ctrl+N", cx, |v, _w, cx| {
                    v.new_tab(cx)
                });
                menu = item(
                    menu,
                    "mi-new-window",
                    "New Window",
                    "Ctrl+Shift+N",
                    cx,
                    |v, _w, cx| {
                        let shared = v.shared.clone();
                        let spec = RootView::fresh_untitled_spec(&shared, Some(cx));
                        open_app_window(cx, &shared, spec);
                    },
                );
                menu = item(menu, "mi-open", "Open", "Ctrl+O", cx, |v, w, cx| {
                    v.pick_and_open(w, cx)
                });
                let recents: Vec<PathBuf> = if settings.recent_enabled {
                    crate::ui::lock_shared(&self.shared).recent.files.clone()
                } else {
                    Vec::new()
                };
                let recent_view_entity = cx.entity();
                let recent_capture = canvas(
                    |bounds, _window, _cx| bounds,
                    move |bounds, _prepaint, _window, cx| {
                        recent_view_entity.update(cx, |v, _cx| {
                            v.recent_row_bounds = Some(bounds);
                        });
                    },
                )
                .absolute()
                .inset_0();
                menu = menu.child(
                    div()
                        .id("mi-recent")
                        .relative()
                        .flex()
                        .flex_row()
                        .items_center()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(self.recent_sub_open, |d| d.bg(palette.menu_hover))
                        .hover(|s| s.bg(palette.menu_hover))
                        .on_mouse_move(cx.listener(|v, _e, _w, cx| {
                            if !v.recent_sub_open {
                                v.recent_sub_open = true;
                                cx.notify();
                            }
                        }))
                        .child(recent_capture)
                        .child(div().flex_1().child("Recent Files"))
                        .child(div().text_color(palette.text_dim).child("›"))
                        .when(self.recent_sub_open, |this| {
                            this.child(
                                deferred(
                                    match self.recent_row_bounds {
                                        Some(bounds) => anchored()
                                            .attach(bounds, Anchor::TopRight)
                                            .anchor(Anchor::TopLeft)
                                            .snap_to_window_with_margin(px(8.0)),
                                        None => anchored()
                                            .anchor(Anchor::TopRight)
                                            .snap_to_window_with_margin(px(8.0)),
                                    }
                                    .child({
                                        let mut sub = div()
                                            .flex()
                                            .flex_col()
                                            .min_w(px(220.0))
                                            .p_1()
                                            .rounded_md()
                                            .bg(palette.menu)
                                            .border_1()
                                            .border_color(palette.border)
                                            .shadow_lg()
                                            .text_size(px(13.0))
                                            .occlude()
                                            .on_mouse_move(cx.listener(|v, _e, _w, cx| {
                                                if !v.recent_sub_open {
                                                    v.recent_sub_open = true;
                                                    cx.notify();
                                                }
                                            }))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|v, _e, _w, cx| {
                                                    v.overlay_out_close = None;
                                                    cx.stop_propagation();
                                                }),
                                            );
                                        if recents.is_empty() {
                                            sub = sub.child(
                                                div()
                                                    .px_2()
                                                    .py_1()
                                                    .text_color(palette.text_dim)
                                                    .child("No recent files"),
                                            );
                                        }
                                        for p in recents.iter() {
                                            let name = p
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_else(|| p.display().to_string());
                                            let full = p.clone();
                                            sub = sub.child(
                                                div()
                                                    .id(format!("recent-{}", p.display()))
                                                    .flex_none()
                                                    .px_2()
                                                    .py_1()
                                                    .rounded_md()
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(palette.menu_hover))
                                                    .child(name)
                                                    .on_click(cx.listener(
                                                        move |v, _e, window, cx| {
                                                            v.open_menu = None;
                                                            v.recent_sub_open = false;
                                                            v.open_paths(
                                                                vec![full.clone()],
                                                                false,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            );
                                        }
                                        sub = sub.child(
                                            div()
                                                .id("recent-clear")
                                                .px_2()
                                                .py_1()
                                                .rounded_md()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(palette.menu_hover))
                                                .child("Clear Recent")
                                                .on_click(cx.listener(|v, _e, _w, cx| {
                                                    v.open_menu = None;
                                                    v.recent_sub_open = false;
                                                    let mut s = crate::ui::lock_shared(&v.shared);
                                                    s.recent.files.clear();
                                                    let r = s.recent.clone();
                                                    let _ = s.store.save_recent(&r);
                                                    cx.notify();
                                                })),
                                        );
                                        sub
                                    }),
                                )
                                .priority(3),
                            )
                        }),
                );
                menu = item(menu, "mi-save", "Save", "Ctrl+S", cx, |v, w, cx| {
                    v.save_active(w, cx)
                });
                menu = item(
                    menu,
                    "mi-save-as",
                    "Save As",
                    "Ctrl+Shift+S",
                    cx,
                    |v, w, cx| v.save_as_active(w, cx),
                );
                menu = item(
                    menu,
                    "mi-save-all",
                    "Save All",
                    "Ctrl+Alt+S",
                    cx,
                    |v, w, cx| v.save_all(w, cx),
                );
                menu = item(
                    menu,
                    "mi-page-setup",
                    "Page Setup...",
                    "",
                    cx,
                    |v, w, cx| v.page_setup(w, cx),
                );
                menu = item(menu, "mi-print", "Print...", "Ctrl+P", cx, |v, w, cx| {
                    v.print_document(w, cx)
                });
                menu = item(
                    menu,
                    "mi-close-tab",
                    "Close Tab",
                    "Ctrl+W",
                    cx,
                    |v, w, cx| v.act_close_tab(&CloseTab, w, cx),
                );
                menu = item(menu, "mi-exit", "Exit", "Ctrl+Q", cx, |v, w, cx| {
                    if v.on_should_close(w, cx) {
                        w.remove_window();
                    }
                });
            }
            MenuKind::Edit => {
                menu = item_enabled(
                    menu,
                    "mi-undo",
                    "Undo",
                    "Ctrl+Z",
                    can_undo,
                    cx,
                    |v, w, cx| v.act_undo(&UndoEdit, w, cx),
                );
                menu = item_enabled(
                    menu,
                    "mi-redo",
                    "Redo",
                    "Ctrl+Y",
                    can_redo,
                    cx,
                    |v, w, cx| v.act_redo(&RedoEdit, w, cx),
                );
                menu = item_enabled(
                    menu,
                    "mi-cut",
                    "Cut",
                    "Ctrl+X",
                    has_selection,
                    cx,
                    |v, w, cx| v.act_cut(&CutEdit, w, cx),
                );
                menu = item_enabled(
                    menu,
                    "mi-copy",
                    "Copy",
                    "Ctrl+C",
                    has_selection,
                    cx,
                    |v, w, cx| v.act_copy(&CopyEdit, w, cx),
                );
                menu = item_enabled(
                    menu,
                    "mi-paste",
                    "Paste",
                    "Ctrl+V",
                    has_clipboard,
                    cx,
                    |v, w, cx| v.do_paste(w, cx),
                );
                menu = item_enabled(
                    menu,
                    "mi-delete",
                    "Delete",
                    "Del",
                    has_selection,
                    cx,
                    |v, w, cx| v.act_delete(&DeleteEdit, w, cx),
                );
                menu = menu.child(div().h(px(1.0)).bg(palette.border).my_1());
                menu = item(menu, "mi-find", "Find", "Ctrl+F", cx, |v, w, cx| {
                    v.open_find(false, w, cx)
                });
                menu = item_enabled(
                    menu,
                    "mi-find-next",
                    "Find Next",
                    "F3",
                    has_query,
                    cx,
                    |v, w, cx| v.act_find_next(&FindNext, w, cx),
                );
                menu = item_enabled(
                    menu,
                    "mi-find-prev",
                    "Find Previous",
                    "Shift+F3",
                    has_query,
                    cx,
                    |v, w, cx| v.act_find_prev(&FindPrevious, w, cx),
                );
                menu = item(menu, "mi-replace", "Replace", "Ctrl+H", cx, |v, w, cx| {
                    v.open_find(true, w, cx)
                });
                menu = item(menu, "mi-goto", "Go To", "Ctrl+G", cx, |v, w, cx| {
                    v.open_goto(w, cx)
                });
                menu = item_enabled(
                    menu,
                    "mi-select-all",
                    "Select All",
                    "Ctrl+A",
                    has_text,
                    cx,
                    |v, w, cx| v.act_select_all(&SelectAllEdit, w, cx),
                );
                menu = item(menu, "mi-time-date", "Time/Date", "F5", cx, |v, w, cx| {
                    v.insert_time_date(w, cx)
                });
                menu = menu.child(div().h(px(1.0)).bg(palette.border).my_1());
                menu = item(
                    menu,
                    "mi-duplicate-line",
                    "Duplicate Line",
                    "Ctrl+D",
                    cx,
                    |v, w, cx| v.act_duplicate_line(&DuplicateLine, w, cx),
                );
                menu = item(
                    menu,
                    "mi-move-line-up",
                    "Move Line Up",
                    "Alt+Up",
                    cx,
                    |v, w, cx| v.act_move_line_up(&MoveLineUp, w, cx),
                );
                menu = item(
                    menu,
                    "mi-move-line-down",
                    "Move Line Down",
                    "Alt+Down",
                    cx,
                    |v, w, cx| v.act_move_line_down(&MoveLineDown, w, cx),
                );
                menu = item(menu, "mi-dedent", "Outdent", "Shift+Tab", cx, |v, w, cx| {
                    v.act_dedent_lines(&DedentLines, w, cx)
                });
            }
            MenuKind::View => {
                menu = item(menu, "mi-zoom-in", "Zoom In", "Ctrl+=", cx, |v, w, cx| {
                    v.act_zoom_in(&ZoomIn, w, cx)
                });
                menu = item(menu, "mi-zoom-out", "Zoom Out", "Ctrl+-", cx, |v, w, cx| {
                    v.act_zoom_out(&ZoomOut, w, cx)
                });
                menu = item(
                    menu,
                    "mi-zoom-reset",
                    "Restore Default Zoom",
                    "Ctrl+0",
                    cx,
                    |v, w, cx| v.act_zoom_reset(&ZoomReset, w, cx),
                );
                let wrap_label = if settings.word_wrap {
                    "Word Wrap ✓"
                } else {
                    "Word Wrap"
                };
                menu = item(menu, "mi-wrap", wrap_label, "", cx, |v, w, cx| {
                    v.act_toggle_wrap(&ToggleWrap, w, cx)
                });
                let line_numbers_label = if settings.line_numbers {
                    "Line Numbers ✓"
                } else {
                    "Line Numbers"
                };
                menu = item(
                    menu,
                    "mi-line-numbers",
                    line_numbers_label,
                    "",
                    cx,
                    |v, w, cx| v.act_toggle_line_numbers(&ToggleLineNumbers, w, cx),
                );
                let cur_line_label = if settings.highlight_current_line {
                    "Highlight Current Line ✓"
                } else {
                    "Highlight Current Line"
                };
                menu = item(
                    menu,
                    "mi-highlight-line",
                    cur_line_label,
                    "",
                    cx,
                    |v, w, cx| {
                        v.act_toggle_current_line_highlight(&ToggleCurrentLineHighlight, w, cx)
                    },
                );
                let status_label = if settings.status_bar {
                    "Status Bar ✓"
                } else {
                    "Status Bar"
                };
                menu = item(menu, "mi-status", status_label, "", cx, |v, w, cx| {
                    v.act_toggle_status(&ToggleStatusBar, w, cx)
                });
                if !settings.top_tab_bar {
                    let sidebar_label = if !settings.sidebar_collapsed {
                        "Sidebar ✓"
                    } else {
                        "Sidebar"
                    };
                    menu = item(
                        menu,
                        "mi-sidebar",
                        sidebar_label,
                        "Ctrl+B",
                        cx,
                        |v, _w, cx| v.toggle_sidebar(cx),
                    );
                }
                let top_label = if self.always_on_top {
                    "Always on Top ✓"
                } else {
                    "Always on Top"
                };
                menu = item(
                    menu,
                    "mi-always-on-top",
                    top_label,
                    "Ctrl+Alt+T",
                    cx,
                    |v, w, cx| v.act_toggle_always_on_top(&ToggleAlwaysOnTop, w, cx),
                );
            }
        }
        menu
    }

    pub(super) fn render_tab_menu(&mut self, menu: TabContextMenu, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let mut col = div()
            .debug_selector(|| "tab-menu".to_owned())
            .flex()
            .flex_col()
            .min_w(px(230.0))
            .p_1()
            .rounded(px(8.0))
            .bg(palette.menu)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::ui::tooltip::popover_shadow())
            .text_size(px(13.0))
            .occlude()
            // Any button: a right press on another tab then opens its menu.
            .on_mouse_down_out(cx.listener(|v, _e: &MouseDownEvent, _w, cx| {
                v.tab_menu = None;
                cx.notify();
            }));
        for (position, entry) in self.tab_menu_entries(menu).into_iter().enumerate() {
            if position == 1 {
                col = col.child(div().h(px(1.0)).bg(palette.border).my_1());
            }
            let (action, tab_id, id) = (entry.action, menu.tab_id, entry.id);
            col = col.child(
                menu_row(
                    id,
                    entry.label.to_owned(),
                    entry.shortcut.to_owned(),
                    palette,
                    cx,
                    entry.enabled,
                    move |v, w, cx| v.run_tab_menu_action(tab_id, action, w, cx),
                )
                .debug_selector(move || id.to_owned()),
            );
        }
        col
    }

    pub(super) fn render_context_menu(
        &mut self,
        menu_state: ContextMenu,
        cx: &mut Context<Self>,
    ) -> impl gpui::IntoElement {
        let palette = self.palette;
        let has_selection = self.active_tab().is_some_and(|t| t.buffer.has_selection());
        let can_undo = self.active_tab().is_some_and(|t| t.buffer.can_undo());
        let can_redo = self.active_tab().is_some_and(|t| t.buffer.can_redo());
        let select_all = Self::select_all_enabled(self.active_tab());
        let mut col = div()
            .id("context-menu")
            .flex()
            .flex_col()
            .min_w(px(210.0))
            .max_w(px(320.0))
            .max_h(px(360.0))
            .track_scroll(&self.context_menu_scroll_handle)
            .overflow_scroll()
            .p_1()
            .rounded(px(8.0))
            .bg(palette.menu)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::ui::tooltip::popover_shadow())
            .text_size(px(13.0))
            .occlude()
            .on_mouse_down_out(cx.listener(|v, e: &MouseDownEvent, _w, cx| {
                // A right press on the editor repositions the menu (the
                // editor handler opens the replacement); anything else is
                // an outside click that dismisses it.
                if e.button != MouseButton::Right && v.context_menu.is_some() {
                    v.context_menu = None;
                    cx.notify();
                }
            }));
        let separator = |col: Stateful<Div>, palette: crate::theme::Palette| {
            col.child(div().h(px(1.0)).bg(palette.border).my_1())
        };
        let target = menu_state.spell_target;
        if menu_state.misspelled && target.is_some() {
            let issue_kind = menu_state.issue_kind;
            let issue_action = menu_state.issue_action;
            let word = menu_state.word.clone();
            if issue_action == crate::spellcheck::CorrectiveAction::Delete {
                let label = format!("Delete repeated \"{word}\"");
                col = col.child(
                    div()
                        .id("spell-delete-repeated")
                        .flex_none()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.menu_hover))
                        .child(label)
                        .on_click(cx.listener(move |v, _e, w, cx| {
                            v.context_menu = None;
                            let Some((mut s, e)) = target.and_then(|t| v.live_spell_target(t))
                            else {
                                return;
                            };
                            if let Some(tab) = v.active_tab_mut() {
                                if s > 0 && tab.buffer.char_at(s - 1) == Some(' ') {
                                    s -= 1;
                                }
                                tab.buffer.set_selection(s, e);
                                tab.buffer.insert_text("");
                                tab.buffer.collapse(s);
                            }
                            v.after_edit(w, cx, "");
                            v.invalidate_spellcheck(false);
                            v.restore_editor_focus(w, cx);
                        })),
                );
            } else {
                if menu_state.suggestions.is_empty() {
                    let msg = if self.pending_suggest_word.as_deref() == Some(word.as_str()) {
                        "Checking suggestions…"
                    } else {
                        "No suggestions"
                    };
                    col = col.child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_1()
                            .italic()
                            .text_color(palette.text_dim)
                            .child(msg),
                    );
                }
                for suggestion in menu_state.suggestions.iter() {
                    let suggestion = suggestion.clone();
                    let label = match issue_kind {
                        crate::spellcheck::SpellIssueKind::Spacing => {
                            if suggestion == " " {
                                "Collapse extra spaces".to_owned()
                            } else {
                                format!("Remove space before \"{suggestion}\"")
                            }
                        }
                        _ => suggestion.clone(),
                    };
                    let orig_word = word.clone();
                    col = col.child(
                        div()
                            .id(format!("spell-suggestion-{suggestion}"))
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(palette.menu_hover))
                            .child(label)
                            .on_click(cx.listener(move |v, _e, w, cx| {
                                v.context_menu = None;
                                let Some((s, e)) = target.and_then(|t| v.live_spell_target(t))
                                else {
                                    return;
                                };
                                if let Some(tab) = v.active_tab_mut() {
                                    tab.buffer.set_selection(s, e);
                                    tab.buffer.insert_text(&suggestion);
                                    tab.buffer.collapse(s + suggestion.chars().count());
                                }
                                if issue_kind == crate::spellcheck::SpellIssueKind::Misspelling {
                                    let cfg = v.settings();
                                    if cfg.spellcheck && cfg.autocorrect {
                                        let shared = crate::ui::lock_shared(&v.shared);
                                        if let Some(spell) = &shared.spell {
                                            spell.learn_autocorrect(
                                                orig_word.clone(),
                                                suggestion.clone(),
                                            );
                                        }
                                    }
                                }
                                v.after_edit(w, cx, &suggestion);
                                v.invalidate_spellcheck(false);
                                v.restore_editor_focus(w, cx);
                            })),
                    );
                }
            }
            if issue_kind == crate::spellcheck::SpellIssueKind::Misspelling {
                col = separator(col, palette);
                col = col.child(menu_row(
                    "ctx-ignore",
                    "Ignore All".to_owned(),
                    "".to_owned(),
                    palette,
                    cx,
                    true,
                    {
                        let word = word.clone();
                        move |v, _w, cx| {
                            if target.and_then(|t| v.live_spell_target(t)).is_none() {
                                return;
                            }
                            {
                                let s = crate::ui::lock_shared(&v.shared);
                                if let Some(spell) = &s.spell {
                                    spell.ignore_word(word.clone());
                                }
                            }
                            for tab in &mut v.tabs {
                                tab.spell_infos.retain(|info| info.word != word);
                                tab.spell_errors = tab
                                    .spell_infos
                                    .iter()
                                    .map(|info| {
                                        let s = tab.buffer.utf16_to_char(info.start_utf16);
                                        let e = tab
                                            .buffer
                                            .utf16_to_char(info.start_utf16 + info.len_utf16);
                                        (s, e, info.kind)
                                    })
                                    .collect();
                            }
                            v.invalidate_spellcheck(false);
                            cx.notify();
                        }
                    },
                ));
                col = col.child(menu_row(
                    "ctx-add-dict",
                    "Add to Dictionary".to_owned(),
                    "".to_owned(),
                    palette,
                    cx,
                    true,
                    {
                        let word = word.clone();
                        move |v, _w, cx| {
                            if target.and_then(|t| v.live_spell_target(t)).is_none() {
                                return;
                            }
                            {
                                let s = crate::ui::lock_shared(&v.shared);
                                if let Some(spell) = &s.spell {
                                    spell.add_to_dictionary(word.clone());
                                }
                            }
                            for tab in &mut v.tabs {
                                tab.spell_infos.retain(|info| info.word != word);
                                tab.spell_errors = tab
                                    .spell_infos
                                    .iter()
                                    .map(|info| {
                                        let s = tab.buffer.utf16_to_char(info.start_utf16);
                                        let e = tab
                                            .buffer
                                            .utf16_to_char(info.start_utf16 + info.len_utf16);
                                        (s, e, info.kind)
                                    })
                                    .collect();
                            }
                            v.invalidate_spellcheck(false);
                            cx.notify();
                        }
                    },
                ));
            }
            if menu_state.spell_only {
                return col;
            }
            col = separator(col, palette);
        }
        col = col.child(menu_row(
            "ctx-undo",
            "Undo".to_owned(),
            "Ctrl+Z".to_owned(),
            palette,
            cx,
            can_undo,
            |v, w, cx| v.act_undo(&UndoEdit, w, cx),
        ));
        col = col.child(menu_row(
            "ctx-redo",
            "Redo".to_owned(),
            "Ctrl+Y".to_owned(),
            palette,
            cx,
            can_redo,
            |v, w, cx| v.act_redo(&RedoEdit, w, cx),
        ));
        col = separator(col, palette);
        col = col.child(menu_row(
            "ctx-cut",
            "Cut".to_owned(),
            "Ctrl+X".to_owned(),
            palette,
            cx,
            has_selection,
            |v, w, cx| v.act_cut(&CutEdit, w, cx),
        ));
        col = col.child(menu_row(
            "ctx-copy",
            "Copy".to_owned(),
            "Ctrl+C".to_owned(),
            palette,
            cx,
            has_selection,
            |v, w, cx| v.act_copy(&CopyEdit, w, cx),
        ));
        // Asked here, so the spelling popover (returned above) never does.
        let has_clipboard = self.clipboard().paste_available();
        col = col.child(menu_row(
            "ctx-paste",
            "Paste".to_owned(),
            "Ctrl+V".to_owned(),
            palette,
            cx,
            has_clipboard,
            |v, w, cx| v.do_paste(w, cx),
        ));
        col = col.child(menu_row(
            "ctx-delete",
            "Delete".to_owned(),
            "Del".to_owned(),
            palette,
            cx,
            has_selection,
            |v, w, cx| v.act_delete(&DeleteEdit, w, cx),
        ));
        col = separator(col, palette);
        col = col.child(menu_row(
            "ctx-select-all",
            "Select All".to_owned(),
            "Ctrl+A".to_owned(),
            palette,
            cx,
            select_all,
            |v, w, cx| v.act_select_all(&SelectAllEdit, w, cx),
        ));
        col
    }
}

fn menu_row(
    id: &'static str,
    label: String,
    shortcut: String,
    palette: crate::theme::Palette,
    cx: &mut Context<RootView>,
    enabled: bool,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let mut row = div()
        .id(id)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .px_2()
        .py_1()
        .rounded_md()
        .child(div().flex_1().min_w_0().child(label))
        .child(
            div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(palette.text_dim)
                .child(shortcut),
        );
    if enabled {
        row = row.cursor_pointer().hover(|s| s.bg(palette.menu_hover));
    } else {
        row = row.text_color(palette.text_dim);
    }
    row.on_mouse_move(cx.listener(|v, _e, _w, cx| {
        if v.recent_sub_open {
            v.recent_sub_open = false;
            cx.notify();
        }
    }))
    .on_click(cx.listener(move |v, _e, w, cx| {
        cx.stop_propagation();
        if !enabled {
            return;
        }
        v.open_menu = None;
        v.recent_sub_open = false;
        v.context_menu = None;
        v.tab_menu = None;
        f(v, w, cx);
        v.restore_editor_focus(w, cx);
    }))
}
