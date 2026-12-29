//! Window titlebar, banner, and status bar rendering.
//! Tab surfaces (sidebar and top tab bar) live in `super::tabs`.

use gpui::{
    Anchor, Context, Div, InteractiveElement, MouseDownEvent, ParentElement, Stateful, Styled,
    Window, WindowControlArea, anchored, canvas, deferred, div, point, prelude::*, px,
};

use crate::theme::Palette;

use super::super::root_view::{Banner, RootView, Stage, StatusMenuKind};
use super::overlays::small_button;

fn fmt_count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Monochrome 13×13 spellcheck glyph ("A" with a crisp wavy underline) for the
/// status bar — inherits `palette.text_dim` / `palette.text` like every other
/// status-bar element, with no accent/danger color splash.
const SPELL_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="currentColor" d="M7.2 2h1.6l3.4 9h-1.6l-.8-2.2H6.2L5.4 11H3.8l3.4-9zm-.5 5.4h2.6L8 3.9 6.7 7.4zM2.3 13.7l1.4-1.2 1.4 1.2 1.4-1.2 1.4 1.2 1.4-1.2 1.4 1.2 1.4-1.2 1.4 1.2-.8.9-.6-.5-1.4 1.2-1.4-1.2-1.4 1.2-1.4-1.2-1.4 1.2-1.4-1.2-.6.5-.8-.9z"/></svg>"#;

impl RootView {
    pub(super) fn render_banner(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let palette = self.palette;
        // The save-conflict prompt outranks the passive external-change
        // notice: it is the one holding a queued save.
        if let Some(conflict) = self.pending_save_conflict.clone() {
            return Some(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .bg(palette.menu)
                    .border_b_1()
                    .border_color(palette.accent)
                    .text_size(px(12.0))
                    .child(div().flex_1().min_w_0().child(format!(
                        "{} changed on disk. Overwrite it, reload it, or save as a new file?",
                        conflict.path.display()
                    )))
                    .child(small_button(
                        "conflict-overwrite",
                        "Overwrite",
                        palette,
                        cx,
                        |v, _w, cx| v.resolve_save_conflict_overwrite(cx),
                    ))
                    .child(small_button(
                        "conflict-reload",
                        "Reload",
                        palette,
                        cx,
                        |v, _w, cx| v.resolve_save_conflict_reload(cx),
                    ))
                    .child(small_button(
                        "conflict-save-as",
                        "Save As",
                        palette,
                        cx,
                        |v, _w, cx| v.resolve_save_conflict_save_as(cx),
                    ))
                    .child(
                        div()
                            .id("conflict-cancel")
                            .px_2()
                            .cursor_pointer()
                            .child("×")
                            .on_click(cx.listener(|v, _e, _w, cx| {
                                v.cancel_save_conflict(cx);
                            })),
                    ),
            );
        }
        match &self.banner {
            None => None,
            Some(Banner::Error(msg)) => {
                let msg = msg.clone();
                Some(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(palette.menu)
                        .border_b_1()
                        .border_color(palette.danger)
                        .text_size(px(12.0))
                        .child(div().flex_1().min_w_0().child(msg))
                        .child(
                            div()
                                .id("banner-dismiss")
                                .px_2()
                                .cursor_pointer()
                                .child("×")
                                .on_click(cx.listener(|v, _e, _w, cx| {
                                    v.banner = None;
                                    cx.notify();
                                })),
                        ),
                )
            }
            Some(Banner::ExternalChanged { path }) => {
                let path = path.clone();
                Some(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .bg(palette.menu)
                        .border_b_1()
                        .border_color(palette.accent)
                        .text_size(px(12.0))
                        .child(div().flex_1().min_w_0().child(format!(
                            "{} changed on disk outside Scintilla.",
                            path.display()
                        )))
                        .child(small_button("banner-reload", "Reload", palette, cx, {
                            let p = path.clone();
                            move |v: &mut RootView, _w: &mut Window, cx: &mut Context<RootView>| {
                                v.reload_tab_from_disk(&p, cx);
                            }
                        }))
                        .child(small_button("banner-keep", "Keep Mine", palette, cx, {
                            let p = path.clone();
                            move |v: &mut RootView, _w: &mut Window, cx: &mut Context<RootView>| {
                                v.keep_mine(&p, cx);
                            }
                        })),
                )
            }
        }
    }

    pub(crate) fn reload_tab_from_disk(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let tab_id = self
            .tabs
            .iter()
            .find(|t| t.path.as_deref() == Some(path))
            .map(|t| t.id);
        self.banner = None;
        let Some(tab_id) = tab_id else {
            if self.resume_queue_after_reload {
                self.resume_queue_after_reload = false;
                self.pump_save_queue(cx);
            }
            cx.notify();
            return;
        };
        let path_buf = path.to_path_buf();
        let path_label = path_buf.display().to_string();
        let weak = cx.entity().downgrade();
        let window_handle = self.window_handle;
        cx.spawn(async move |_w, async_cx| {
            let loaded = async_cx
                .background_executor()
                .spawn(async move { crate::file_io::load_file(&path_buf) })
                .await;
            async_cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| {
                        let reload_error = match loaded {
                            Ok(loaded) => {
                                if let Some(tab) = v.tabs.iter_mut().find(|t| t.id == tab_id) {
                                    let cursor = tab.buffer.cursor();
                                    tab.buffer.set_rope(loaded.text);
                                    tab.buffer.collapse(cursor);
                                    tab.saved_version = tab.buffer.version();
                                    tab.saved_encoding = loaded.encoding;
                                    tab.saved_eol = loaded.eol;
                                    tab.encoding = loaded.encoding;
                                    tab.eol = loaded.eol;
                                    tab.disk_modified = loaded.modified;
                                    tab.disk_len = loaded.len;
                                    tab.rev += 1;
                                    tab.refresh_dirty();
                                }
                                None
                            }
                            Err(e) => Some(e.to_string()),
                        };
                        v.mark_session_dirty();
                        // A reload requested from the save-conflict prompt
                        // resumes the paused queue; a failed reload aborts it
                        // rather than closing a tab that was never saved.
                        if v.resume_queue_after_reload {
                            v.resume_queue_after_reload = false;
                            match reload_error {
                                None => v.pump_save_queue(cx),
                                Some(e) => {
                                    v.save_queue.clear();
                                    v.pending_completion = None;
                                    v.banner = Some(Banner::Error(format!(
                                        "Could not reload {path_label}: {e}"
                                    )));
                                }
                            }
                        }
                        cx.notify();
                    });
                    if let Some(wh) = window_handle {
                        let _ = wh.update(cx, |v, window, cx| v.clamp_scroll(Some(window), cx));
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn keep_mine(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if let Ok(meta) = std::fs::metadata(path)
            && let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|t| t.path.as_deref() == Some(path))
        {
            tab.disk_modified = meta.modified().ok();
            tab.disk_len = meta.len();
        }
        self.banner = None;
        cx.notify();
    }

    pub(super) fn render_title_bar(&mut self, window: &Window) -> Div {
        let palette = self.palette;
        let maximized = window.is_maximized();
        let doc_title: gpui::SharedString = if self.stage == Stage::Settings {
            "Settings".into()
        } else {
            self.active_tab()
                .map(|t| t.display_name())
                .unwrap_or_default()
        };
        let tooltips = self.settings().tooltips;
        let control = |id: &'static str,
                       glyph: &'static str,
                       tip_label: &'static str,
                       area: WindowControlArea|
         -> Stateful<Div> {
            div()
                .id(id)
                .flex_none()
                .w(px(44.0))
                .h(px(32.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(palette.text_dim)
                .window_control_area(area)
                .hover(|s| s.bg(palette.card).text_color(palette.text))
                .when(tooltips.shows_standard(), |d| {
                    d.tooltip(move |_w, cx| crate::ui::tooltip::tip(tip_label, palette, cx))
                })
                .child(glyph)
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(32.0))
            .flex_none()
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(32.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .flex_none()
                            .mr(px(10.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(palette.text)
                            .child("Scintilla"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(palette.text_dim)
                            .child(doc_title),
                    ),
            )
            .child(control(
                "win-min",
                "\u{2212}",
                "Minimize",
                WindowControlArea::Min,
            ))
            .child(control(
                "win-max",
                if maximized { "❐" } else { "□" },
                if maximized { "Restore" } else { "Maximize" },
                WindowControlArea::Max,
            ))
            .child(control("win-close", "×", "Close", WindowControlArea::Close))
    }

    pub(super) fn render_status_bar(&mut self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let (ln, col, counts, eol_label, enc_label, overwrite) = match self.active_tab() {
            Some(tab) => {
                let (line, col) = tab.buffer.line_col(tab.buffer.cursor());
                let counts = if tab.buffer.has_selection() {
                    let (start, end) = tab.buffer.selection();
                    format!("{} chars selected", fmt_count(end - start))
                } else {
                    format!(
                        "{} chars · {} words",
                        fmt_count(tab.buffer.len_chars()),
                        tab.buffer
                            .word_count()
                            .map_or_else(|| "…".to_owned(), fmt_count)
                    )
                };
                (
                    line,
                    col,
                    counts,
                    tab.eol.label().to_owned(),
                    tab.encoding.label().to_owned(),
                    tab.buffer.overwrite_mode(),
                )
            }
            None => (
                1,
                1,
                String::new(),
                "CRLF".to_owned(),
                "UTF-8".to_owned(),
                false,
            ),
        };
        let spell_count = if self.settings().spellcheck {
            self.active_tab().map_or(0, |tab| {
                if tab.spell_rev == tab.rev {
                    tab.spell_errors.len()
                } else {
                    0
                }
            })
        } else {
            0
        };
        let zoom_pct = (self.zoom * 100.0).round() as i32;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(18.0))
            .h(px(28.0))
            .px(px(16.0))
            .flex_none()
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.border)
            .text_size(px(11.0))
            .text_color(palette.text_dim)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|v, _e, _w, cx| {
                    if v.context_menu.is_some() {
                        v.context_menu = None;
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .id("status-lncol")
                    .flex_none()
                    .cursor_pointer()
                    .hover(|s| s.text_color(palette.text))
                    .when(self.settings().tooltips.shows_detailed(), |d| {
                        d.tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip_key("Go to line", "Ctrl+G", palette, cx)
                        })
                    })
                    .child(format!("Ln {ln}, Col {col}"))
                    .on_click(cx.listener(|v, _e, w, cx| v.open_goto(w, cx))),
            )
            .child(div().flex_none().child(counts))
            .when(spell_count > 0, |row| {
                let label = if spell_count == 1 {
                    "1 issue".to_owned()
                } else {
                    format!("{spell_count} issues")
                };
                let show_detailed = self.settings().tooltips.shows_detailed();
                row.child(
                    div()
                        .id("status-spell-issues")
                        .group("status-spell-issues")
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .hover(|s| s.text_color(palette.text))
                        .when(show_detailed, |d| {
                            d.tooltip(move |_w, cx| {
                                crate::ui::tooltip::tip(
                                    "Jump to next spelling or writing issue",
                                    palette,
                                    cx,
                                )
                            })
                        })
                        .child(
                            gpui::svg()
                                .data(SPELL_SVG)
                                .size(px(12.0))
                                .text_color(palette.text_dim)
                                .group_hover("status-spell-issues", |s| s.text_color(palette.text)),
                        )
                        .child(label)
                        .on_click(cx.listener(|v, _e, w, cx| v.jump_to_next_spell_issue(w, cx))),
                )
            })
            .child(
                div()
                    .id("status-overwrite")
                    .flex_none()
                    .cursor_pointer()
                    .hover(|s| s.text_color(palette.text))
                    .when(self.settings().tooltips.shows_detailed(), |d| {
                        d.tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip_key("Toggle overwrite mode", "Ins", palette, cx)
                        })
                    })
                    .text_color(if overwrite {
                        palette.text
                    } else {
                        palette.text_dim
                    })
                    .child(if overwrite { "OVR" } else { "INS" })
                    .on_click(cx.listener(|v, _e, _w, cx| {
                        if v.stage == Stage::Editor
                            && let Some(tab) = v.active_tab_mut()
                        {
                            tab.buffer.toggle_overwrite();
                        }
                        cx.notify();
                    })),
            )
            // The spacer takes what is left over, so a transfer's progress
            // appears and goes without moving anything beside it.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .children(self.clipboard_activity().map(|t| t.to_string())),
            )
            .child(
                div()
                    .id("status-zoom")
                    .debug_selector(|| "status-zoom".to_owned())
                    .flex_none()
                    .cursor_pointer()
                    .hover(|s| s.text_color(palette.text))
                    .when(self.settings().tooltips.shows_detailed(), |d| {
                        d.tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip_key("Reset zoom to 100%", "Ctrl+0", palette, cx)
                        })
                    })
                    .child(format!("{zoom_pct}%"))
                    .on_click(cx.listener(|v, _e, w, cx| v.set_zoom(1.0, w, cx))),
            )
            .child(self.render_status_menu_button(StatusMenuKind::Eol, eol_label, palette, cx))
            .child(self.render_status_menu_button(StatusMenuKind::Encoding, enc_label, palette, cx))
    }

    /// A status-bar value that opens a small chooser above itself. Its
    /// painted bounds are captured each frame so the popover attaches to
    /// the real item instead of a guessed position.
    fn render_status_menu_button(
        &mut self,
        kind: StatusMenuKind,
        label: String,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let open = self.status_menu == Some(kind);
        let capture = {
            let entity = cx.entity();
            canvas(
                |bounds, _window, _cx| bounds,
                move |bounds, _prepaint, _window, cx| {
                    entity.update(cx, |v, _cx| match kind {
                        StatusMenuKind::Encoding => v.status_encoding_bounds = Some(bounds),
                        StatusMenuKind::Eol => v.status_eol_bounds = Some(bounds),
                    });
                },
            )
            .absolute()
            .inset_0()
        };
        let mut item = div()
            .id(kind.id())
            .relative()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .hover(|s| s.text_color(palette.text))
            .when(self.settings().tooltips.shows_detailed(), |d| {
                d.tooltip(move |_w, cx| {
                    let label = match kind {
                        StatusMenuKind::Encoding => "Change text encoding",
                        StatusMenuKind::Eol => "Change line ending",
                    };
                    crate::ui::tooltip::tip(label, palette, cx)
                })
            })
            .child(capture)
            .child(label)
            .child(div().text_size(px(9.0)).child("\u{25be}"))
            .on_click(cx.listener(move |v, e, _w, cx| {
                if v.overlay_click_consumed(kind.overlay_id(), e) {
                    cx.notify();
                    return;
                }
                v.status_menu = if v.status_menu == Some(kind) {
                    None
                } else {
                    Some(kind)
                };
                cx.notify();
            }));
        if open {
            let bounds = match kind {
                StatusMenuKind::Encoding => self.status_encoding_bounds,
                StatusMenuKind::Eol => self.status_eol_bounds,
            };
            let anchored_menu = match bounds {
                Some(bounds) => anchored()
                    .attach(bounds, Anchor::TopLeft)
                    .anchor(Anchor::BottomLeft)
                    .offset(point(px(0.0), px(-2.0)))
                    .snap_to_window_with_margin(px(8.0)),
                None => anchored()
                    .anchor(Anchor::BottomRight)
                    .snap_to_window_with_margin(px(8.0)),
            };
            item = item.child(
                deferred(anchored_menu.child(self.render_status_menu(kind, palette, cx)))
                    .priority(2),
            );
        }
        item
    }

    fn render_status_menu(
        &mut self,
        kind: StatusMenuKind,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let current_encoding = self.active_tab().map(|t| t.encoding);
        let current_eol = self.active_tab().map(|t| t.eol);
        let mut col = div()
            .flex()
            .flex_col()
            .min_w(px(180.0))
            .p_1()
            .rounded(px(8.0))
            .bg(palette.menu)
            .border_1()
            .border_color(palette.border)
            .shadow(crate::ui::tooltip::popover_shadow())
            .text_size(px(13.0))
            .occlude()
            .on_mouse_down_out(cx.listener(move |v, e: &MouseDownEvent, _w, cx| {
                v.overlay_out_close = Some((kind.overlay_id(), e.button, e.position));
                v.status_menu = None;
                cx.notify();
            }));
        match kind {
            StatusMenuKind::Encoding => {
                for encoding in crate::file_io::Encoding::all() {
                    let selected = current_encoding == Some(encoding);
                    col = col.child(self.status_menu_row(
                        format!("status-enc-{encoding:?}"),
                        encoding.label(),
                        selected,
                        palette,
                        cx,
                        move |v, cx| {
                            if let Some(tab) = v.active_tab_mut() {
                                tab.encoding = encoding;
                                tab.refresh_dirty();
                            }
                            v.status_menu = None;
                            v.mark_session_dirty();
                            cx.notify();
                        },
                    ));
                }
            }
            StatusMenuKind::Eol => {
                for eol in crate::file_io::LineEnding::all() {
                    let selected = current_eol == Some(eol);
                    col = col.child(self.status_menu_row(
                        format!("status-eol-{eol:?}"),
                        eol.label(),
                        selected,
                        palette,
                        cx,
                        move |v, cx| {
                            if let Some(tab) = v.active_tab_mut() {
                                tab.eol = eol;
                                tab.refresh_dirty();
                            }
                            v.status_menu = None;
                            v.mark_session_dirty();
                            cx.notify();
                        },
                    ));
                }
            }
        }
        col
    }

    fn status_menu_row(
        &mut self,
        id: String,
        label: &'static str,
        selected: bool,
        palette: Palette,
        cx: &mut Context<Self>,
        f: impl Fn(&mut RootView, &mut Context<RootView>) + 'static,
    ) -> Stateful<Div> {
        let mut row = div()
            .id(id)
            .flex_none()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|s| s.bg(palette.card))
            .child(label);
        if selected {
            row = row.bg(palette.active_card).text_color(palette.accent);
        }
        row.on_click(cx.listener(move |v, _e, _w, cx| f(v, cx)))
    }
}
