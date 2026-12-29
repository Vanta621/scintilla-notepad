//! Reusable settings UI primitives (popovers, toggles, segmented rows).

use gpui::{
    Anchor, Context, Div, InteractiveElement, ParentElement, Stateful, Styled, Window, anchored,
    canvas, deferred, div, point, prelude::*, px,
};

use crate::theme::Palette;

use super::super::root_view::{OverlayId, RootView, SettingsPopover};

/// Panel shared by the font and style popovers; closes on outside press.
pub(super) fn popover_panel(
    id: OverlayId,
    content: impl gpui::IntoElement,
    palette: Palette,
    cx: &mut Context<RootView>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .w(px(320.0))
        .p_1()
        .rounded(px(8.0))
        .bg(palette.menu)
        .border_1()
        .border_color(palette.border)
        .shadow(crate::ui::tooltip::popover_shadow())
        .text_size(px(13.0))
        .occlude()
        .on_mouse_down_out(cx.listener(move |v, e: &gpui::MouseDownEvent, _w, cx| {
            v.overlay_out_close = Some((id, e.button, e.position));
            v.settings_popover = None;
            cx.notify();
        }))
        .on_scroll(cx.listener(|_v, _e: &gpui::ScrollEvent, _w, cx| {
            // A wheel inside the popover (scrolling the font list) must not
            // reach the Settings list, which dismisses open popovers. This
            // sits on the panel, not the list: gpui registers an element's
            // own scroll listener after its interactive one, so stopping on
            // the list would also stop the list from scrolling.
            cx.stop_propagation();
            cx.notify();
        }))
        .child(content)
}

/// A labelled row that opens a popover below itself. The click guard
/// stops the outside-press close from being undone by the same click.
pub(super) struct PopoverRowSpec {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) value: String,
    pub(super) open: bool,
    pub(super) overlay: OverlayId,
    /// Painted bounds of the trigger row from the previous frame; the
    /// popover attaches to it so it opens under the value, not the window
    /// origin.
    pub(super) anchor_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    pub(super) popover: Div,
    pub(super) tooltips: crate::session::TooltipMode,
    /// When `Some`, the row stays mounted (preserving layout) in a dimmed,
    /// non-interactive state with this tooltip reason.
    pub(super) disabled_reason: Option<&'static str>,
}

pub(super) fn settings_popover_row(
    spec: PopoverRowSpec,
    palette: Palette,
    cx: &mut Context<RootView>,
) -> Stateful<Div> {
    let PopoverRowSpec {
        id,
        label,
        value,
        open,
        overlay,
        anchor_bounds,
        popover,
        tooltips,
        disabled_reason,
    } = spec;
    let mut row = div()
        .id(id)
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(palette.card)
        .border_1()
        .border_color(palette.border);
    if let Some(reason) = disabled_reason {
        let show_tip = tooltips.shows_standard();
        row = row.opacity(0.42).when(show_tip, |d| {
            d.tooltip(move |_w, cx| crate::ui::tooltip::tip(reason, palette, cx))
        });
    } else {
        row = row
            .cursor_pointer()
            .hover(|s| {
                s.bg(palette.panel)
                    .border_color(palette.accent.opacity(0.65))
            })
            .when(tooltips.shows_detailed(), |d| {
                d.tooltip(move |_w, cx| crate::ui::tooltip::tip("Click to choose", palette, cx))
            })
            .on_click(cx.listener(move |v, e, _w, cx| {
                if v.overlay_click_consumed(overlay, e) {
                    cx.notify();
                    return;
                }
                let target = match overlay {
                    OverlayId::FontPopover => SettingsPopover::Font,
                    OverlayId::StylePopover => SettingsPopover::Style,
                    OverlayId::LanguagePopover => SettingsPopover::Language,
                    OverlayId::Menu(_) | OverlayId::StatusEncoding | OverlayId::StatusEol => return,
                };
                v.settings_popover = if v.settings_popover == Some(target) {
                    None
                } else {
                    Some(target)
                };
                cx.notify();
            }));
    }
    row = row
        .child(div().text_size(px(13.0)).child(label.to_owned()))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(palette.text_dim)
                        .child(value),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(palette.text_dim)
                        .child("▾"),
                ),
        );
    let capture_entity = cx.entity();
    let capture = canvas(
        |bounds, _window, _cx| bounds,
        move |bounds, _prepaint, _window, cx| {
            capture_entity.update(cx, |v, _cx| match overlay {
                OverlayId::FontPopover => v.font_family_row_bounds = Some(bounds),
                OverlayId::StylePopover => v.font_style_row_bounds = Some(bounds),
                OverlayId::LanguagePopover => v.spell_language_row_bounds = Some(bounds),
                OverlayId::Menu(_) | OverlayId::StatusEncoding | OverlayId::StatusEol => {}
            });
        },
    )
    .absolute()
    .inset_0();
    row = row.child(capture);
    if open && disabled_reason.is_none() {
        // Attach to the trigger's bottom-right (where the value and ▾ sit)
        // and let the anchored element flip above when the window bottom is
        // near.
        let anchored_menu = match anchor_bounds {
            Some(bounds) => anchored()
                .attach(bounds, Anchor::BottomRight)
                .anchor(Anchor::TopRight)
                .offset(point(px(0.0), px(4.0))),
            None => anchored()
                .anchor(Anchor::TopLeft)
                .offset(point(px(0.0), px(42.0))),
        }
        .snap_to_window_with_margin(px(8.0));
        row = row.child(deferred(anchored_menu.child(popover)).priority(2));
    }
    row
}

pub(super) fn toggle_row(
    id: &'static str,
    label: &str,
    desc: &str,
    value: bool,
    palette: Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    toggle_row_with_disabled(
        id,
        label,
        desc,
        value,
        None,
        crate::session::TooltipMode::Off,
        palette,
        cx,
        f,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_row_with_disabled(
    id: &'static str,
    label: &str,
    desc: &str,
    value: bool,
    disabled_reason: Option<&'static str>,
    tooltips: crate::session::TooltipMode,
    palette: Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let mut row = div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .px_2()
        .py_1()
        .rounded_md();
    if let Some(reason) = disabled_reason {
        let show_tip = tooltips.shows_standard();
        row = row.opacity(0.42).when(show_tip, |d| {
            d.tooltip(move |_w, cx| crate::ui::tooltip::tip(reason, palette, cx))
        });
    } else {
        row = row
            .cursor_pointer()
            .hover(|s| s.bg(palette.panel))
            .on_click(cx.listener(move |v, _e, w, cx| f(v, w, cx)));
    }
    row.child(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(div().text_size(px(13.0)).child(label.to_owned()))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.text_dim)
                    .child(desc.to_owned()),
            ),
    )
    .child(toggle_pill(value && disabled_reason.is_none(), palette))
}

fn toggle_pill(value: bool, palette: Palette) -> Div {
    let mut pill = div()
        .w(px(38.0))
        .h(px(22.0))
        .rounded_full()
        .flex()
        .items_center()
        .px(px(3.0))
        .flex_none();
    pill = if value {
        pill.bg(palette.accent).justify_end()
    } else {
        pill.bg(palette.border).justify_start()
    };
    pill.child(
        div()
            .w(px(16.0))
            .h(px(16.0))
            .rounded_full()
            .bg(palette.active_card),
    )
}

pub(super) fn segmented_row(
    group_id: &str,
    options: &[(&'static str, &str, bool)],
    palette: Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &'static str, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let items: Vec<(&'static str, &str, bool, Option<&'static str>)> = options
        .iter()
        .map(|&(id, label, selected)| (id, label, selected, None))
        .collect();
    segmented_row_with_disabled(
        group_id,
        &items,
        crate::session::TooltipMode::Off,
        palette,
        cx,
        f,
    )
}

pub(super) fn segmented_row_with_disabled(
    group_id: &str,
    options: &[(&'static str, &str, bool, Option<&'static str>)],
    tooltips: crate::session::TooltipMode,
    palette: Palette,
    cx: &mut Context<RootView>,
    f: impl Fn(&mut RootView, &'static str, &mut Window, &mut Context<RootView>) + 'static,
) -> Stateful<Div> {
    let mut row = div()
        .flex()
        .flex_row()
        // More choices than fit wrap inside the column.
        .flex_wrap()
        .gap(px(6.0))
        .id(format!("segmented-{group_id}"));
    let f = std::sync::Arc::new(f);
    for &(id, label, selected, disabled_reason) in options {
        let mut btn = div()
            .id(format!("{group_id}-{id}"))
            .flex_none()
            .px(px(12.0))
            .py(px(5.0))
            .rounded_full()
            .border_1()
            .text_size(px(12.0))
            .child(label.to_string());
        if let Some(reason) = disabled_reason {
            let show_tip = tooltips.shows_standard();
            btn = btn
                .bg(palette.card)
                .border_color(palette.border.opacity(0.45))
                .text_color(palette.text_dim.opacity(0.38))
                .when(show_tip, |d| {
                    d.tooltip(move |_w, cx| crate::ui::tooltip::tip(reason, palette, cx))
                });
        } else {
            btn = btn.cursor_pointer();
            btn = if selected {
                btn.bg(palette.active_card)
                    .border_color(palette.accent)
                    .text_color(palette.text)
            } else {
                btn.bg(palette.card)
                    .border_color(palette.border)
                    .text_color(palette.text_dim)
            };
            let opt_id: &'static str = id;
            let f = f.clone();
            btn = btn
                .hover(|s| {
                    s.bg(palette.active_card)
                        .border_color(palette.accent.opacity(0.6))
                        .text_color(palette.text)
                })
                .on_click(cx.listener(move |v, _e, w, cx| f(v, opt_id, w, cx)));
        }
        row = row.child(btn);
    }
    row
}
