//! Tab surfaces: sidebar tab list (vertical) and top tab bar
//! (horizontal), sharing the same tab model (activate,
//! middle-click/\u{2715} close, drag reorder).

use gpui::{
    Context, Div, DragMoveEvent, InteractiveElement, MouseButton, ParentElement, ScrollEvent,
    SharedString, Stateful, Styled, Window, canvas, div, prelude::*, px, svg,
};

use super::super::root_view::{MenuKind, RootView, SidebarDrag, SidebarResizeDrag};
use super::TabDrag;

pub(super) const GEAR_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M19.65 9.66L22.03 10.14L22.03 13.86L19.65 14.34L19.39 15.06L19.06 15.76L20.41 17.78L17.78 20.41L15.76 19.06L15.06 19.39L14.34 19.65L13.86 22.03L10.14 22.03L9.66 19.65L8.94 19.39L8.24 19.06L6.22 20.41L3.59 17.78L4.94 15.76L4.61 15.06L4.35 14.34L1.97 13.86L1.97 10.14L4.35 9.66L4.61 8.94L4.94 8.24L3.59 6.22L6.22 3.59L8.24 4.94L8.94 4.61L9.66 4.35L10.14 1.97L13.86 1.97L14.34 4.35L15.06 4.61L15.76 4.94L17.78 3.59L20.41 6.22L19.06 8.24L19.39 8.94ZM15.4 12a3.4 3.4 0 1 1-6.8 0a3.4 3.4 0 1 1 6.8 0Z"/></svg>"#;

impl RootView {
    /// Horizontal tab strip (top-tab-bar setting): same tab model
    /// as the sidebar (activate, middle-click/\u{2715} close, drag
    /// reorder) laid out along the top, with new-tab and the menus
    /// at the right end.
    pub(super) fn render_top_tab_bar(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let tabs_snapshot: Vec<(u64, SharedString, SharedString, bool)> = self
            .tabs
            .iter()
            .map(|t| {
                let tip_label: SharedString = t
                    .path
                    .as_ref()
                    .map(|p| p.display().to_string().into())
                    .unwrap_or_else(|| t.display_name());
                (t.id, t.display_name(), tip_label, t.dirty)
            })
            .collect();
        let active_id = self.active_tab().map(|t| t.id);
        let tab_offset = self.tabs_scroll_handle.offset();
        let tab_max_offset = self.tabs_scroll_handle.max_offset();
        let has_overflow = tab_max_offset.x > px(1.0);
        let can_scroll_left = -tab_offset.x > px(1.0);
        let can_scroll_right = -tab_offset.x < tab_max_offset.x - px(1.0);

        let mut chips = div()
            .id("top-tabs-scroll")
            .track_scroll(&self.tabs_scroll_handle)
            .flex()
            .flex_row()
            .gap_1()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .on_scroll(
                cx.listener(|v: &mut RootView, event: &ScrollEvent, window, cx| {
                    let max_x = v.tabs_scroll_handle.max_offset().x;
                    if max_x <= px(0.0) {
                        return;
                    }
                    cx.stop_propagation();
                    let delta = event.delta.pixel_delta(px(36.0));
                    let step = if f32::from(delta.x).abs() >= f32::from(delta.y).abs() {
                        delta.x
                    } else {
                        delta.y
                    };
                    v.smooth_scroll_tabs(step, px(0.0), window, cx);
                }),
            )
            .on_drag_move(cx.listener(
                |v: &mut RootView, event: &DragMoveEvent<TabDrag>, window, cx| {
                    let Some(bounds) = v.tab_strip_bounds else {
                        return;
                    };
                    let max_x = v.tabs_scroll_handle.max_offset().x;
                    if max_x <= px(0.0) {
                        return;
                    }
                    let pos = event.event.position;
                    let edge = px(44.0);
                    if pos.x < bounds.left() + edge {
                        v.smooth_scroll_tabs(px(48.0), px(0.0), window, cx);
                    } else if pos.x > bounds.right() - edge {
                        v.smooth_scroll_tabs(px(-48.0), px(0.0), window, cx);
                    }
                },
            ));
        for (idx, (id, name, tip_label, dirty)) in tabs_snapshot.into_iter().enumerate() {
            let is_active = Some(id) == active_id;
            let drag_name = name.clone();
            let mut chip = div()
                .id(format!("top-tab-{id}"))
                .relative()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .pl(px(12.0))
                .pr(px(8.0))
                .py(px(7.0))
                .h(px(34.0))
                .rounded_t(px(7.0))
                .border_1()
                .border_b_0()
                .border_color(if is_active {
                    palette.border
                } else {
                    gpui::rgba(0x00000000)
                })
                .bg(if is_active {
                    palette.bg
                } else {
                    gpui::rgba(0x00000000)
                })
                .when(!is_active, |d| {
                    d.hover(|s| {
                        s.bg(palette.card.opacity(0.65))
                            .border_color(palette.border)
                            .text_color(palette.text)
                    })
                })
                .tooltip(move |_w, cx| crate::ui::tooltip::tip(tip_label.clone(), palette, cx))
                .cursor_pointer()
                .on_click(cx.listener(move |v: &mut RootView, _e, _w, cx| {
                    if let Some(pos) = v.tabs.iter().position(|t| t.id == id)
                        && v.active != pos
                    {
                        v.set_active_tab(pos, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |v: &mut RootView, _e, window, cx| {
                        v.close_tab_by_id(id, window, cx);
                    }),
                );
            let mut title = div()
                .id(format!("top-tab-text-{id}"))
                .flex_none()
                .max_w(px(200.0))
                .overflow_hidden()
                .truncate()
                .text_size(px(12.0))
                .child(name);
            if is_active {
                title = title.text_color(palette.text);
            } else {
                title = title.text_color(palette.text_dim);
            }
            if dirty {
                chip = chip.child(dirty_dot(true, palette));
            }
            chip = chip.child(title);
            chip = chip.child(
                div()
                    .id(format!("top-tab-close-{id}"))
                    .flex_none()
                    .px_1()
                    .rounded(px(4.0))
                    .text_size(px(11.0))
                    .text_color(palette.text_dim.opacity(0.65))
                    .cursor_pointer()
                    .child("\u{00d7}")
                    .hover(|s| s.bg(palette.card).text_color(palette.text))
                    .tooltip(move |_w, cx| {
                        crate::ui::tooltip::tip_key("Close tab", "Ctrl+W", palette, cx)
                    })
                    .on_click(cx.listener(move |v: &mut RootView, _e, window, cx| {
                        cx.stop_propagation();
                        v.close_tab_by_id(id, window, cx);
                    })),
            );
            chip = chip
                .on_drag(
                    TabDrag {
                        from: idx,
                        name: drag_name,
                        dirty,
                        palette,
                    },
                    |drag, _pos, _w, cx| cx.new(|_| drag.clone()),
                )
                .on_drop(
                    cx.listener(move |v: &mut RootView, drag: &TabDrag, _w, cx| {
                        v.reorder_tab(drag.from, idx, cx);
                    }),
                );
            chips = chips.child(chip);
        }
        let mut bar = div()
            .relative()
            .flex()
            .flex_row()
            .items_end()
            .gap_0()
            .min_h(px(40.0))
            .px(px(8.0))
            .pt(px(6.0))
            .flex_none()
            .bg(palette.panel)
            // Bottom hairline sits behind the tabs so the active tab's `bg`
            // seamlessly connects into the editor canvas with no 1px seam.
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(palette.border),
            );

        if has_overflow {
            let mut left_btn = div()
                .id("top-tabs-scroll-left")
                .flex_none()
                .w(px(22.0))
                .h(px(26.0))
                .mb(px(4.0))
                .mr(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .text_size(px(14.0))
                .tooltip(move |_w, cx| crate::ui::tooltip::tip("Scroll tabs left", palette, cx))
                .child("\u{2039}");
            if can_scroll_left {
                left_btn = left_btn
                    .text_color(palette.text_dim)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.card).text_color(palette.text))
                    .on_click(cx.listener(|v, _e, window, cx| {
                        v.smooth_scroll_tabs(px(180.0), px(0.0), window, cx);
                    }));
            } else {
                left_btn = left_btn.text_color(palette.text_dim.opacity(0.28));
            }
            bar = bar.child(left_btn);
        }

        let strip_entity = cx.entity();
        let mut scroll_shell = div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_end()
            .child(chips)
            .child(
                canvas(
                    |bounds, _w, _cx| bounds,
                    move |bounds, _, _w, cx| {
                        strip_entity.update(cx, |v, _cx| v.tab_strip_bounds = Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );
        if can_scroll_left {
            scroll_shell = scroll_shell.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom(px(1.0))
                    .left_0()
                    .w(px(22.0))
                    .bg(gpui::linear_gradient(
                        90.0,
                        gpui::linear_color_stop(palette.panel, 0.0),
                        gpui::linear_color_stop(palette.panel.opacity(0.0), 1.0),
                    )),
            );
        }
        if can_scroll_right {
            scroll_shell = scroll_shell.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom(px(1.0))
                    .right_0()
                    .w(px(22.0))
                    .bg(gpui::linear_gradient(
                        270.0,
                        gpui::linear_color_stop(palette.panel, 0.0),
                        gpui::linear_color_stop(palette.panel.opacity(0.0), 1.0),
                    )),
            );
        }
        bar = bar.child(scroll_shell);

        if has_overflow {
            let mut right_btn = div()
                .id("top-tabs-scroll-right")
                .flex_none()
                .w(px(22.0))
                .h(px(26.0))
                .mb(px(4.0))
                .ml(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .text_size(px(14.0))
                .tooltip(move |_w, cx| crate::ui::tooltip::tip("Scroll tabs right", palette, cx))
                .child("\u{203A}");
            if can_scroll_right {
                right_btn = right_btn
                    .text_color(palette.text_dim)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.card).text_color(palette.text))
                    .on_click(cx.listener(|v, _e, window, cx| {
                        v.smooth_scroll_tabs(px(-180.0), px(0.0), window, cx);
                    }));
            } else {
                right_btn = right_btn.text_color(palette.text_dim.opacity(0.28));
            }
            bar = bar.child(right_btn);
        }

        bar.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .h(px(34.0))
                .pb_1()
                .child(
                    div()
                        .id("top-new-tab")
                        .flex_none()
                        .px_2()
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .rounded_md()
                        .text_color(palette.text_dim)
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.card).text_color(palette.text))
                        .tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip_key("New tab", "Ctrl+N", palette, cx)
                        })
                        .on_click(cx.listener(|v, _e, _w, cx| v.new_tab(cx)))
                        .child("+"),
                )
                .child(self.menu_button("File", MenuKind::File, window, cx))
                .child(self.menu_button("Edit", MenuKind::Edit, window, cx))
                .child(self.menu_button("View", MenuKind::View, window, cx))
                .child(
                    div()
                        .id("top-settings-btn")
                        .flex_none()
                        .w(px(28.0))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .tooltip(move |_w, cx| crate::ui::tooltip::tip("Settings", palette, cx))
                        .group("top-settings-btn")
                        .child(
                            div().flex_none().child(
                                svg()
                                    .data(GEAR_SVG)
                                    .size(px(14.0))
                                    .text_color(palette.text_dim)
                                    .group_hover("top-settings-btn", |s| {
                                        s.text_color(palette.text)
                                    }),
                            ),
                        )
                        .hover(|s| s.bg(palette.card))
                        .on_click(cx.listener(|v, _e, window, cx| v.open_settings(window, cx))),
                ),
        )
    }

    pub(super) fn render_sidebar(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let palette = self.palette;
        let armed_collapse = matches!(
            self.sidebar_drag,
            Some(SidebarDrag::Resize(r)) if r.armed_collapse
        );
        let is_resizing = matches!(self.sidebar_drag, Some(SidebarDrag::Resize(_)));
        let mut col = div()
            .id("sidebar-panel")
            .relative()
            .flex()
            .flex_col()
            .w(px(self.sidebar_width))
            .h_full()
            .flex_none()
            .bg(palette.panel)
            .p_3()
            .gap_2()
            .on_hover(cx.listener(|v, hovered: &bool, _w, cx| {
                if !*hovered && v.sidebar_close_pad > 0.0 {
                    v.sidebar_close_pad = 0.0;
                    cx.notify();
                }
            }));

        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .child(self.sidebar_toggle_button(cx))
                .child(self.menu_button("File", MenuKind::File, window, cx))
                .child(self.menu_button("Edit", MenuKind::Edit, window, cx))
                .child(self.menu_button("View", MenuKind::View, window, cx)),
        );

        let tabs_snapshot: Vec<(u64, SharedString, bool, String)> = self
            .tabs
            .iter()
            .map(|t| {
                let preview = t.buffer.live_tab_preview(64);
                (
                    t.id,
                    t.display_name(),
                    t.dirty,
                    if preview.is_empty() {
                        "Empty".to_owned()
                    } else {
                        preview
                    },
                )
            })
            .collect();
        let active_id = self.active_tab().map(|t| t.id);
        let mut tabs_col = div()
            .id("tabs-scroll")
            .track_scroll(&self.tabs_scroll_handle)
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .on_scroll(
                cx.listener(|v: &mut RootView, event: &ScrollEvent, window, cx| {
                    let max_y = v.tabs_scroll_handle.max_offset().y;
                    if max_y <= px(0.0) {
                        return;
                    }
                    cx.stop_propagation();
                    let delta = event.delta.pixel_delta(px(36.0));
                    if f32::from(delta.y) > 0.0 && v.sidebar_close_pad > 0.0 {
                        v.sidebar_close_pad = 0.0;
                    }
                    v.smooth_scroll_tabs(px(0.0), delta.y, window, cx);
                }),
            )
            .on_drag_move(cx.listener(
                |v: &mut RootView, event: &DragMoveEvent<TabDrag>, window, cx| {
                    let Some(bounds) = v.tab_strip_bounds else {
                        return;
                    };
                    let max_y = v.tabs_scroll_handle.max_offset().y;
                    if max_y <= px(0.0) {
                        return;
                    }
                    let pos = event.event.position;
                    let edge = px(36.0);
                    if pos.y < bounds.top() + edge {
                        v.smooth_scroll_tabs(px(0.0), px(42.0), window, cx);
                    } else if pos.y > bounds.bottom() - edge {
                        v.smooth_scroll_tabs(px(0.0), px(-42.0), window, cx);
                    }
                },
            ));
        for (idx, (id, name, dirty, preview)) in tabs_snapshot.into_iter().enumerate() {
            let is_active = Some(id) == active_id;
            let drag_name = name.clone();
            let mut row = div()
                .id(format!("tab-row-{id}"))
                .flex_none()
                .h(px(62.0))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if is_active {
                    palette.border
                } else {
                    gpui::rgba(0x00000000)
                })
                .bg(if is_active {
                    palette.active_card
                } else {
                    gpui::rgba(0x00000000)
                })
                .when(!is_active, |d| {
                    d.hover(|s| s.bg(palette.card).border_color(palette.border))
                })
                .cursor_pointer()
                .on_click(cx.listener(move |v: &mut RootView, _e, _w, cx| {
                    if let Some(pos) = v.tabs.iter().position(|t| t.id == id)
                        && v.active != pos
                    {
                        v.set_active_tab(pos, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |v: &mut RootView, _e, window, cx| {
                        v.close_tab_by_id(id, window, cx);
                    }),
                );
            let mut text_col = div()
                .id(format!("tab-text-{id}"))
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0();
            let mut title_row = div().flex().flex_row().items_center().gap_1();
            let mut title = div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .text_size(px(13.0))
                .child(name.clone());
            if is_active {
                title = title.text_color(palette.text);
            } else {
                title = title.text_color(palette.text_dim);
            }
            title_row = title_row.child(dirty_dot(dirty, palette));
            title_row = title_row.child(title);
            text_col = text_col.child(title_row);
            text_col = text_col.child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .line_clamp(2)
                    .text_size(px(11.0))
                    .text_color(palette.text_dim)
                    .child(preview.clone()),
            );
            row = row.child(text_col);
            let close_id = format!("tab-close-{id}");
            row = row.child(
                div()
                    .id(close_id)
                    .flex_none()
                    .px_1()
                    .rounded_md()
                    .text_color(palette.text_dim)
                    .cursor_pointer()
                    .child("×")
                    .hover(|s| s.bg(palette.menu).text_color(palette.text))
                    .on_click(cx.listener(move |v: &mut RootView, _e, window, cx| {
                        cx.stop_propagation();
                        v.close_tab_by_id(id, window, cx);
                    })),
            );
            row = row
                .on_drag(
                    TabDrag {
                        from: idx,
                        name: drag_name,
                        dirty,
                        palette,
                    },
                    |drag, _pos, _w, cx| cx.new(|_| drag.clone()),
                )
                .on_drop(
                    cx.listener(move |v: &mut RootView, drag: &TabDrag, _w, cx| {
                        v.reorder_tab(drag.from, idx, cx);
                    }),
                );
            tabs_col = tabs_col.child(row);
        }
        if self.sidebar_close_pad > 0.0 {
            tabs_col = tabs_col.child(div().flex_none().h(px(self.sidebar_close_pad)));
        }
        col = col.child(
            div()
                .id("new-tab-btn")
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .rounded_md()
                .text_color(palette.text_dim)
                .cursor_pointer()
                .hover(|s| s.bg(palette.card).text_color(palette.text))
                .tooltip(move |_w, cx| {
                    crate::ui::tooltip::tip_key("New tab", "Ctrl+N", palette, cx)
                })
                .on_click(cx.listener(|v, _e, _w, cx| v.new_tab(cx)))
                .child(div().flex_1().min_w_0().child("New tab"))
                .child(div().flex_none().child("+")),
        );
        let sidebar_strip_entity = cx.entity();
        col = col.child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(tabs_col)
                .child(
                    canvas(
                        |bounds, _w, _cx| bounds,
                        move |bounds, _, _w, cx| {
                            sidebar_strip_entity
                                .update(cx, |v, _cx| v.tab_strip_bounds = Some(bounds));
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        );

        col = col.child(
            div()
                .id("settings-btn")
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(palette.text_dim)
                .group("settings-btn")
                .child(
                    div().flex_none().child(
                        svg()
                            .data(GEAR_SVG)
                            .size(px(14.0))
                            .text_color(palette.text_dim)
                            .group_hover("settings-btn", |s| s.text_color(palette.text)),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(palette.text)
                        .child("Settings"),
                )
                .hover(|s| s.bg(palette.card).text_color(palette.text))
                .on_click(cx.listener(|v, _e, window, cx| v.open_settings(window, cx))),
        );

        // Thin 1px visual seam centered inside a 10px interactive hit surface:
        // drag to resize, drag past left threshold to arm collapse on release,
        // double-click to reset to default width.
        let seam_color = if armed_collapse {
            palette.danger
        } else if is_resizing {
            palette.accent
        } else {
            palette.border
        };
        let seam_w = if armed_collapse || is_resizing {
            px(2.0)
        } else {
            px(1.0)
        };
        col = col.child(
            div()
                .id("sidebar-resize-edge")
                .group("sidebar-resize-edge")
                .absolute()
                .top_0()
                .bottom_0()
                .right(px(-5.0))
                .w(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_col_resize()
                .tooltip(move |_w, cx| {
                    crate::ui::tooltip::tip(
                        "Drag to resize · Double-click to reset · Pull left to close",
                        palette,
                        cx,
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, event: &gpui::MouseDownEvent, _w, cx| {
                        cx.stop_propagation();
                        if event.click_count >= 2 {
                            v.sidebar_drag = None;
                            v.sidebar_width = crate::session::DEFAULT_SIDEBAR_WIDTH;
                            v.update_settings(cx, |s| {
                                s.sidebar_width = crate::session::DEFAULT_SIDEBAR_WIDTH;
                            });
                            cx.notify();
                            return;
                        }
                        let x = f32::from(event.position.x);
                        v.sidebar_drag = Some(SidebarDrag::Resize(SidebarResizeDrag {
                            start_width: v.sidebar_width,
                            start_x: x,
                            prev_x: x,
                            armed_collapse: false,
                        }));
                        cx.notify();
                    }),
                )
                .child(div().h_full().w(seam_w).bg(seam_color).group_hover(
                    "sidebar-resize-edge",
                    |s| {
                        s.w(px(2.0)).bg(if armed_collapse {
                            palette.danger
                        } else {
                            palette.accent
                        })
                    },
                )),
        );
        col
    }

    fn reorder_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        self.context_menu = None;
        let active_id = self.active_tab().map(|t| t.id);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if let Some(id) = active_id
            && let Some(pos) = self.tabs.iter().position(|t| t.id == id)
        {
            self.active = pos;
        }
        self.scroll_active_tab_into_view();
        self.mark_session_dirty();
        cx.notify();
    }

    pub(super) fn sidebar_toggle_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let palette = self.palette;
        let collapsed = self.sidebar_collapsed;
        div()
            .id(if collapsed {
                "expand-btn"
            } else {
                "collapse-btn"
            })
            .flex_none()
            .w(px(26.0))
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .text_size(px(13.0))
            .text_color(palette.text_dim)
            .hover(|s| s.bg(palette.card).text_color(palette.text))
            .tooltip(move |_w, cx| {
                let label = if collapsed {
                    "Expand sidebar"
                } else {
                    "Collapse sidebar"
                };
                crate::ui::tooltip::tip_key(label, "Ctrl+B", palette, cx)
            })
            .child(if collapsed { "»" } else { "«" })
            .on_click(cx.listener(|v, _e, _w, cx| v.toggle_sidebar(cx)))
    }
}

/// Fixed-size unsaved marker shared by both tab surfaces: the slot is
/// always laid out, only its paint toggles, so a tab never reflows when
/// it turns dirty or clean.
fn dirty_dot(dirty: bool, palette: crate::theme::Palette) -> Div {
    let mut dot = div().flex_none().w(px(5.0)).h(px(5.0)).rounded_full();
    if dirty {
        dot = dot.bg(palette.accent);
    }
    dot
}
