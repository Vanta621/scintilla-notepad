//! Rendering and UI event/action wiring for `RootView`.

mod actions;
mod chrome;
mod menus;
mod overlays;
mod pointer;
mod tabs;

use gpui::{
    Anchor, Context, InteractiveElement, MouseButton, ParentElement, Styled, Window, anchored,
    deferred, div, point, prelude::*, px,
};

use super::root_view::{RootView, Stage};

#[derive(Clone)]
pub(super) struct TabDrag {
    pub(super) from: usize,
}

impl gpui::Render for TabDrag {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(gpui::black().opacity(0.7))
            .text_color(gpui::white())
            .child("tab")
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
        self.settings_popover = None;
        let _ = window;
        cx.notify();
    }
}

impl gpui::Render for RootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let settings = self.settings();
        let collapsed = self.sidebar_collapsed;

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
            let mut row = div().flex().flex_row().flex_1().min_h_0();
            if !collapsed && !settings.top_tab_bar {
                row = row.child(self.render_sidebar(window, cx));
            }
            row = row.child(self.render_editor_stage(window, cx));
            row
        };
        root = root.child(main);

        if settings.status_bar && self.stage == Stage::Editor {
            root = root.child(self.render_status_bar(cx));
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

        if let Some(pending) = self.pending_confirm.clone() {
            root = root.child(self.render_confirm_dialog(pending, cx));
        }

        if self.license_open && self.stage == Stage::Settings {
            root = root.child(self.render_license_dialog(window, cx));
        }

        root
    }
}
