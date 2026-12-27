//! Smooth floating tooltips in GPUI's tooltip layer, modelled on Code Xylem's
//! pointer-clearance shell so tooltips never flicker or fight the cursor.

use gpui::{
    AnyView, App, BoxShadow, Context, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::*, px,
};

/// Two-layer elevation shadow for floating popovers and menus: a tight 1px
/// contact shadow paired with a soft diffused drop, clean on Light and Dark.
pub fn popover_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(1.0), gpui::black().opacity(0.14)).blur_radius(px(3.0)),
        BoxShadow::new(px(0.0), px(8.0), gpui::black().opacity(0.20)).blur_radius(px(22.0)),
    ]
}

fn tooltip_shadow() -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(1.0), gpui::black().opacity(0.14)).blur_radius(px(2.0)),
        BoxShadow::new(px(0.0), px(4.0), gpui::black().opacity(0.18)).blur_radius(px(12.0)),
    ]
}

use crate::theme::Palette;

const TOOLTIP_CLEAR_TOP: f32 = 18.0;
const TOOLTIP_CLEAR_BOTTOM: f32 = 10.0;
const TOOLTIP_CLEAR_X: f32 = 12.0;

struct ScintillaTooltip {
    label: SharedString,
    shortcut: Option<SharedString>,
    palette: Palette,
}

impl Render for ScintillaTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut card = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(p.border)
            .bg(p.menu)
            .shadow(tooltip_shadow())
            .font_family("DM Sans")
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(p.text)
            .whitespace_nowrap()
            .child(self.label.clone());

        if let Some(key) = &self.shortcut {
            card = card.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(p.panel)
                    .border_1()
                    .border_color(p.border.opacity(0.75))
                    .text_size(px(10.0))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(p.text_dim)
                    .child(key.clone()),
            );
        }

        div()
            .pt(px(TOOLTIP_CLEAR_TOP))
            .pb(px(TOOLTIP_CLEAR_BOTTOM))
            .pl(px(TOOLTIP_CLEAR_X))
            .pr(px(TOOLTIP_CLEAR_X))
            .child(card)
    }
}

/// Build a tooltip view with a label and optional keyboard shortcut badge.
pub fn tip_key(
    label: impl Into<SharedString>,
    shortcut: impl Into<SharedString>,
    palette: Palette,
    cx: &mut App,
) -> AnyView {
    let label = label.into();
    let shortcut = Some(shortcut.into());
    cx.new(move |_| ScintillaTooltip {
        label,
        shortcut,
        palette,
    })
    .into()
}

/// Build a simple label-only tooltip view.
pub fn tip(label: impl Into<SharedString>, palette: Palette, cx: &mut App) -> AnyView {
    let label = label.into();
    cx.new(move |_| ScintillaTooltip {
        label,
        shortcut: None,
        palette,
    })
    .into()
}
