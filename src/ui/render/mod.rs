//! Rendering and UI event/action wiring for `RootView`.

mod actions;
mod chrome;
mod menus;
mod overlays;
mod pointer;
mod tabs;

#[cfg(test)]
pub(crate) use pointer::{
    AUTOSCROLL_DEADZONE_PX, autoscroll_cursor_style, autoscroll_velocity_px_per_sec,
    drag_autoscroll_velocity,
};
#[cfg(test)]
pub(crate) use tabs::{compute_tab_reorder_target, tab_drop_beyond_strip};

use gpui::{
    Anchor, Context, DispatchPhase, InteractiveElement, MouseButton, MouseMoveEvent, ParentElement,
    PathBuilder, SharedString, Styled, Window, anchored, canvas, deferred, div, fill, point,
    prelude::*, px, size,
};

use crate::theme::Palette;

use super::root_view::{RootView, SidebarDrag, Stage};

#[derive(Clone)]
pub(super) struct TabDrag {
    pub(super) tab_id: u64,
    pub(super) name: SharedString,
    pub(super) dirty: bool,
    pub(super) palette: Palette,
}

impl gpui::Render for TabDrag {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut pill = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(12.0))
            .h(px(32.0))
            .max_w(px(220.0))
            .rounded(px(7.0))
            .bg(p.active_card)
            .border_1()
            .border_color(p.accent.opacity(0.85))
            .shadow(crate::ui::tooltip::popover_shadow())
            .text_size(px(12.0))
            .text_color(p.text);
        if self.dirty {
            pill = pill.child(
                div()
                    .flex_none()
                    .w(px(5.0))
                    .h(px(5.0))
                    .rounded_full()
                    .bg(p.accent),
            );
        }
        pill.child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .truncate()
                .child(self.name.clone()),
        )
    }
}

impl RootView {
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_confirm.is_some() {
            return;
        }
        self.stage = Stage::Settings;
        self.open_menu = None;
        self.recent_sub_open = false;
        self.context_menu = None;
        self.tab_menu = None;
        self.settings_popover = None;
        self.middle_autoscroll = None;
        self.middle_autoscroll_animating = false;
        self.stop_drag_selection();
        self.pointer_pos = None;
        let _ = window;
        cx.notify();
    }
}

impl gpui::Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let settings = self.settings();
        let collapsed = self.sidebar_collapsed;

        // The confirm modal owns the keyboard while it is up, and hands it
        // back when it goes, however it was opened or answered.
        if self.pending_confirm.is_some() {
            if !self.confirm_focus.is_focused(window) {
                window.focus(&self.confirm_focus.clone(), cx);
            }
        } else if self.confirm_focus.is_focused(window) {
            self.restore_editor_focus(window, cx);
        }

        if std::mem::take(&mut self.save_waits_for_paint) {
            let view = cx.entity().downgrade();
            // Registered while this frame is built, so it runs once the frame
            // is up. The dialog then opens from a task, not from inside the
            // frame callback, where its message loop would re-enter painting.
            window.on_next_frame(move |_window, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |_, cx| {
                        cx.spawn(async move |view, cx| {
                            // An error means the window closed meanwhile.
                            view.update(cx, |v, cx| v.pump_save_queue(cx)).ok();
                        })
                        .detach();
                    });
                }
            });
        }

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(palette.bg)
            .text_color(palette.text)
            .font_family("DM Sans")
            .relative()
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(Self::on_root_middle_mouse_up),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(Self::on_root_middle_mouse_up),
            )
            .key_context(if self.pending_confirm.is_some() {
                "ConfirmDialog"
            } else if self.stage == Stage::Settings {
                "Settings"
            } else {
                "Root"
            });

        root = self.bind_root_actions(root, cx);
        root = root.child(self.render_title_bar(window));

        if let Some(banner) = self.render_banner(cx) {
            root = root.child(banner);
        }

        if settings.top_tab_bar && self.stage == Stage::Editor {
            root = root.child(self.render_top_tab_bar(window, cx));
        }

        let main = if self.stage == Stage::Settings {
            self.render_settings(cx)
        } else {
            let mut row = div().relative().flex().flex_row().flex_1().min_h_0();
            if !collapsed && !settings.top_tab_bar {
                row = row.child(self.render_sidebar(window, cx));
            }
            row = row.child(self.render_editor_stage(window, cx));
            if !collapsed && !settings.top_tab_bar {
                row = row.child(self.render_sidebar_resize_handle(cx));
            }
            if collapsed && !settings.top_tab_bar {
                row = row.child(
                    div()
                        .id("sidebar-pull-edge")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(12.0))
                        .cursor_col_resize()
                        .hover(|s| s.bg(palette.accent.opacity(0.22)))
                        .when(settings.tooltips.shows_detailed(), |d| {
                            d.tooltip(move |_w, cx| {
                                crate::ui::tooltip::tip("Drag right to open sidebar", palette, cx)
                            })
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _e, _w, cx| {
                                v.sidebar_drag = Some(SidebarDrag::PullOpen);
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                );
            }
            row
        };
        root = root.child(main);

        if settings.status_bar && self.stage == Stage::Editor {
            root = root.child(self.render_status_bar(cx));
        }
        // With the status bar off, progress floats over the corner instead.
        if !settings.status_bar
            && let Some(activity) = self.clipboard_activity()
        {
            root = root.child(
                div()
                    .absolute()
                    .right(gpui::px(16.0))
                    .bottom(gpui::px(36.0))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(palette.menu)
                    .border_1()
                    .border_color(palette.border)
                    .text_size(gpui::px(12.0))
                    .text_color(palette.text_dim)
                    .child(activity.to_string()),
            );
        }

        if self.stage == Stage::Settings && self.open_menu.is_some() {
            let kind = self.open_menu.unwrap();
            root = root.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .position(point(px(38.0), px(32.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(self.menu_div(kind, window, cx)),
                )
                .priority(2),
            );
        }

        if let Some(menu) = &self.context_menu {
            let menu_state = overlays::clone_context_menu(menu);
            let pos = menu_state.pos;
            root = root.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .position(pos)
                        .snap_to_window_with_margin(px(8.0))
                        .child(self.render_context_menu(menu_state, cx)),
                )
                .priority(2),
            );
        }

        if let Some(menu) = self.tab_menu
            && self.stage == Stage::Editor
        {
            root = root.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopLeft)
                        .position(menu.pos)
                        .snap_to_window_with_margin(px(8.0))
                        .child(self.render_tab_menu(menu, cx)),
                )
                .priority(2),
            );
        }

        if let Some(auto) = self.middle_autoscroll
            && ((auto.target == super::root_view::AutoscrollTarget::Editor
                && self.stage == Stage::Editor)
                || (auto.target == super::root_view::AutoscrollTarget::Settings
                    && self.stage == Stage::Settings
                    && !self.license_open))
        {
            let allow_h =
                auto.target == super::root_view::AutoscrollTarget::Editor && !settings.word_wrap;
            let dx = f32::from(auto.cursor.x - auto.anchor.x);
            let dy = f32::from(auto.cursor.y - auto.anchor.y);
            let cursor = pointer::autoscroll_cursor_style(dx, dy, allow_h);
            let (vx, vy) = pointer::autoscroll_velocity_px_per_sec(dx, dy, allow_h);
            let reticle = div()
                .absolute()
                .left(auto.anchor.x - px(14.0))
                .top(auto.anchor.y - px(14.0))
                .w(px(28.0))
                .h(px(28.0))
                .rounded_full()
                .bg(palette.menu.opacity(0.94))
                .border_1()
                .border_color(palette.border)
                .shadow(crate::ui::tooltip::popover_shadow())
                .child(
                    canvas(
                        |_bounds, _window, _cx| (),
                        move |bounds, (), window, _cx| {
                            let cx_pt = bounds.origin.x + bounds.size.width * 0.5;
                            let cy_pt = bounds.origin.y + bounds.size.height * 0.5;
                            let idle = gpui::Hsla::from(palette.text_dim).opacity(0.72);
                            let active = gpui::Hsla::from(palette.accent);

                            let paint_tri =
                                |window: &mut Window,
                                 a: gpui::Point<gpui::Pixels>,
                                 b: gpui::Point<gpui::Pixels>,
                                 c: gpui::Point<gpui::Pixels>,
                                 color: gpui::Hsla| {
                                    let mut pb = PathBuilder::fill();
                                    pb.move_to(a);
                                    pb.line_to(b);
                                    pb.line_to(c);
                                    pb.close();
                                    if let Ok(path) = pb.build() {
                                        window.paint_path(path, color);
                                    }
                                };

                            // Up chevron
                            paint_tri(
                                window,
                                point(cx_pt, cy_pt - px(10.0)),
                                point(cx_pt - px(3.5), cy_pt - px(6.0)),
                                point(cx_pt + px(3.5), cy_pt - px(6.0)),
                                if vy < 0.0 { active } else { idle },
                            );
                            // Down chevron
                            paint_tri(
                                window,
                                point(cx_pt, cy_pt + px(10.0)),
                                point(cx_pt - px(3.5), cy_pt + px(6.0)),
                                point(cx_pt + px(3.5), cy_pt + px(6.0)),
                                if vy > 0.0 { active } else { idle },
                            );
                            if allow_h {
                                // Left chevron
                                paint_tri(
                                    window,
                                    point(cx_pt - px(10.0), cy_pt),
                                    point(cx_pt - px(6.0), cy_pt - px(3.5)),
                                    point(cx_pt - px(6.0), cy_pt + px(3.5)),
                                    if vx < 0.0 { active } else { idle },
                                );
                                // Right chevron
                                paint_tri(
                                    window,
                                    point(cx_pt + px(10.0), cy_pt),
                                    point(cx_pt + px(6.0), cy_pt - px(3.5)),
                                    point(cx_pt + px(6.0), cy_pt + px(3.5)),
                                    if vx > 0.0 { active } else { idle },
                                );
                            }
                            // Center anchor dot
                            let dot_r = px(2.0);
                            let dot_color: gpui::Hsla = if vx != 0.0 || vy != 0.0 {
                                active
                            } else {
                                gpui::Hsla::from(palette.text).opacity(0.85)
                            };
                            window.paint_quad(
                                fill(
                                    gpui::Bounds::new(
                                        point(cx_pt - dot_r, cy_pt - dot_r),
                                        size(dot_r * 2.0, dot_r * 2.0),
                                    ),
                                    dot_color,
                                )
                                .corner_radii(dot_r),
                            );
                        },
                    )
                    .size_full(),
                );
            root = root.child(
                div()
                    .id("middle-autoscroll-overlay")
                    .absolute()
                    .inset_0()
                    .cursor(cursor)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|v, _e, _w, cx| {
                            v.stop_middle_autoscroll(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|v, _e, _w, cx| {
                            v.stop_middle_autoscroll(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(|v, _e, _w, cx| {
                            v.stop_middle_autoscroll(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(reticle),
            );
        }

        if let Some(tab_id) = self.pending_confirm {
            root = root.child(self.render_confirm_dialog(tab_id, cx));
        }

        if self.license_open && self.stage == Stage::Settings {
            root = root.child(self.render_license_dialog(window, cx));
        }

        // Window-level Capture mouse-move listener so active drags (editor
        // scrollbars sitting 8 px from the window edge, drag-selection,
        // sidebar resize, track-hold, middle autoscroll) keep tracking when
        // the pointer crosses outside the window bounds while Win32 holds
        // SetCapture, instead of freezing when `div().on_mouse_move` loses
        // `hitbox.is_hovered(window)`.
        let drag_entity = cx.entity();
        root = root.child(
            canvas(
                |_bounds, _window, _cx| (),
                move |_bounds, (), window, _cx| {
                    let entity = drag_entity.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        if !entity.read(cx).has_active_pointer_drag() {
                            return;
                        }
                        entity.update(cx, |v, cx| v.on_active_drag_mouse_move(event, window, cx));
                    });
                },
            )
            .absolute()
            .size_0(),
        );

        root
    }
}
