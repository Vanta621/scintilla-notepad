//! MIT license modal dialog rendered over the Settings stage.

use gpui::{
    Context, InteractiveElement, ParentElement, Styled, Window, deferred, div, prelude::*, px,
};

use super::super::root_view::RootView;

impl RootView {
    /// Centered license card (same shell as the confirm dialog):
    /// priority-4 occluding scrim, scrollable MIT text capped to the
    /// viewport so it fits small windows, dismissed by the Close
    /// button, an outside press, or Esc (`act_back`).
    pub fn render_license_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Deferred {
        let palette = self.palette;
        let viewport_h = f32::from(window.viewport_size().height);
        let body_max_h = px((viewport_h - 104.0).max(96.0));
        let close_btn = div()
            .id("license-close")
            .flex_none()
            .px_3()
            .py_1()
            .rounded_md()
            .bg(palette.card)
            .border_1()
            .border_color(palette.border)
            .text_size(px(12.0))
            .text_color(palette.text)
            .cursor_pointer()
            .hover(|s| s.bg(palette.menu))
            .child("Close")
            .on_click(cx.listener(|v, _e, _w, cx| {
                v.license_open = false;
                cx.notify();
            }));
        let mut license_text = div()
            .id("license-scroll")
            .track_scroll(&self.license_scroll_handle)
            .flex()
            .flex_col()
            .gap_0()
            .min_h_0()
            .max_h(body_max_h)
            .overflow_scroll();
        for line in include_str!("../../../LICENSE").lines() {
            license_text = license_text.child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.text_dim)
                    .child(if line.is_empty() { " " } else { line }),
            );
        }
        let card = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .max_w(px(520.0))
            .p_4()
            .rounded_md()
            .bg(palette.menu)
            .border_1()
            .border_color(palette.border)
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|v, _e: &gpui::MouseDownEvent, _w, cx| {
                v.license_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(14.0)).child("MIT License"))
                    .child(close_btn),
            )
            .child(license_text);

        deferred(
            div()
                .id("license-scrim")
                .absolute()
                .inset_0()
                .bg(gpui::black().opacity(0.45))
                .flex()
                .items_center()
                .justify_center()
                .p_3()
                .occlude()
                .child(card),
        )
        .priority(4)
    }
}
