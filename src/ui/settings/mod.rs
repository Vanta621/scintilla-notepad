//! Settings stage: working, persisted controls for spellcheck,
//! autocorrect, session/recents, open mode, wrap, font, and theme.

mod license;
pub(crate) mod scrollbar;
mod widgets;

use gpui::{
    Context, Div, FontWeight, InteractiveElement, MouseButton, ParentElement, Styled, canvas, div,
    prelude::*, px,
};

use crate::file_io::{Encoding, LineEnding};
use crate::session::{
    DEFAULT_SIDEBAR_WIDTH, FONT_SIZE_MAX, FONT_SIZE_MIN, OpenMode, Settings, TooltipMode,
};
use crate::theme::{ThemeKind, ThemeStyle};

use super::root_view::{AutoscrollTarget, OverlayId, RootView, SettingsPopover, Stage};
use scrollbar::{SettingsScrollbarTarget, settings_vertical_scrollbar};
use widgets::{
    PopoverRowSpec, popover_panel, segmented_row, segmented_row_with_disabled,
    settings_popover_row, toggle_row, toggle_row_with_disabled,
};

impl RootView {
    pub fn render_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let settings = self.settings();

        // Clear stale popover scrollbar geometry whenever a popover is closed
        // so reopening after scrolling never reads pre-scroll bounds.
        if self.settings_popover != Some(SettingsPopover::Font) {
            self.font_popover_scrolled = false;
            self.settings_scrollbar_bounds[SettingsScrollbarTarget::FontPopover.idx()] = None;
            if self
                .settings_scrollbar_drag
                .is_some_and(|d| d.target == SettingsScrollbarTarget::FontPopover)
            {
                self.settings_scrollbar_drag = None;
            }
            if self.settings_scrollbar_hover == Some(SettingsScrollbarTarget::FontPopover) {
                self.settings_scrollbar_hover = None;
            }
        }
        if self.settings_popover != Some(SettingsPopover::Language) {
            self.settings_scrollbar_bounds[SettingsScrollbarTarget::LanguagePopover.idx()] = None;
            if self
                .settings_scrollbar_drag
                .is_some_and(|d| d.target == SettingsScrollbarTarget::LanguagePopover)
            {
                self.settings_scrollbar_drag = None;
            }
            if self.settings_scrollbar_hover == Some(SettingsScrollbarTarget::LanguagePopover) {
                self.settings_scrollbar_hover = None;
            }
        }

        let section_title = |text: &str, first: bool| {
            let mut d = div()
                .mb(px(4.0))
                .text_size(px(16.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text)
                .child(text.to_owned());
            if !first {
                d = d
                    .mt(px(16.0))
                    .pt(px(14.0))
                    .border_t_1()
                    .border_color(palette.border.opacity(0.65));
            } else {
                d = d.mt(px(4.0));
            }
            d
        };
        let tooltips_detailed = settings.tooltips.shows_detailed();
        let section_header =
            |reset_id: &'static str,
             text: &'static str,
             first: bool,
             is_default: bool,
             cx: &mut Context<RootView>,
             on_reset: fn(&mut RootView, &mut gpui::Window, &mut Context<RootView>)| {
                let mut row = div()
                    .mb(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text)
                            .child(text),
                    );
                if !first {
                    row = row
                        .mt(px(16.0))
                        .pt(px(14.0))
                        .border_t_1()
                        .border_color(palette.border.opacity(0.65));
                } else {
                    row = row.mt(px(4.0));
                }
                let mut reset_btn = div()
                    .id(reset_id)
                    .flex_none()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(5.0))
                    .border_1()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child("Reset");
                if is_default {
                    reset_btn = reset_btn
                        .border_color(palette.border.opacity(0.4))
                        .text_color(palette.text_dim.opacity(0.35));
                } else {
                    reset_btn = reset_btn
                        .bg(palette.card)
                        .border_color(palette.border)
                        .text_color(palette.text_dim)
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(palette.active_card)
                                .border_color(palette.accent.opacity(0.65))
                                .text_color(palette.text)
                        })
                        .when(tooltips_detailed, |d| {
                            let tip_text = format!("Reset {text} to defaults");
                            d.tooltip(move |_w, cx| {
                                crate::ui::tooltip::tip(tip_text.clone(), palette, cx)
                            })
                        })
                        .on_click(cx.listener(move |v, _e, w, cx| {
                            v.settings_reset_armed = false;
                            on_reset(v, w, cx);
                        }));
                }
                row.child(reset_btn)
            };
        let sub_label = |text: &str| {
            div()
                .mt(px(6.0))
                .mb(px(4.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_dim)
                .child(text.to_owned())
        };

        let col = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(palette.bg);

        // Header: Back + title. Placed inside `#settings-scroll` so the
        // Settings scrollbar spans the full height right below the titlebar
        // with no dead gap at the top right.
        let header = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .pt_4()
            .pb_3()
            .child(
                div()
                    .id("settings-back")
                    .flex_none()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(palette.card)
                    .border_1()
                    .border_color(palette.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.menu))
                    .child("← Back")
                    .on_click(cx.listener(|v, _e, w, cx| {
                        v.stage = Stage::Editor;
                        v.license_open = false;
                        v.settings_reset_armed = false;
                        v.stop_middle_autoscroll(cx);
                        let fh = v.focus_handle.clone();
                        w.focus(&fh, cx);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::BOLD)
                    .child("Settings"),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.text_dim)
                    .child("Esc returns to the editor"),
            );

        // A readable inner column: on wide windows the rows would
        // otherwise stretch edge to edge and the toggle pills drift far
        // from their labels.
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .max_w(px(720.0))
            .px_4()
            .pt_1()
            .pb(px(32.0));

        // Language & Proofing — decomposed into Spell Check and Auto-Correct.
        body = body.child(section_header(
            "reset-proofing",
            "Language & Proofing",
            true,
            settings.is_proofing_default(),
            cx,
            |v, _w, cx| {
                v.settings_popover = None;
                v.update_settings(cx, Settings::reset_proofing);
                {
                    let s = crate::ui::lock_shared(&v.shared);
                    if let Some(spell) = &s.spell {
                        spell.set_language(String::new());
                    }
                }
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        body = body.child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_dim)
                .child(
                    "Uses Windows' built-in dictionaries plus local writing checks, fully offline.",
                ),
        );
        body = body.child(toggle_row(
            "set-spellcheck",
            "Spell Check",
            "Red wavy underlines for misspellings & duplicates; accent underlines for style notices",
            settings.spellcheck,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spellcheck;
                if cur && v.settings_popover == Some(SettingsPopover::Language) {
                    v.settings_popover = None;
                }
                v.update_settings(cx, |s| s.spellcheck = !cur);
                v.invalidate_spellcheck(cur);
                cx.notify();
            },
        ));
        let (avail_langs, active_lang) = {
            let s = crate::ui::lock_shared(&self.shared);
            (s.spell_languages.clone(), s.spell_active_language.clone())
        };
        let lang_display = if settings.spell_language.is_empty() {
            match active_lang {
                Some(ref tag) => format!("Auto ({tag})"),
                None => "Auto (Windows)".to_owned(),
            }
        } else {
            settings.spell_language.clone()
        };
        let spell_gate =
            (!settings.spellcheck).then_some("Turn on Spell Check to configure checks");
        let mut lang_items = div()
            .id("lang-popover-list")
            .track_scroll(&self.lang_list_scroll_handle)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .min_h_0()
            .max_h(px(260.0))
            .pr(px(2.0))
            .overflow_scroll();
        let auto_selected = settings.spell_language.is_empty();
        lang_items = lang_items.child(
            div()
                .id("spell-lang-auto")
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(auto_selected, |d| {
                    d.bg(palette.active_card).text_color(palette.accent)
                })
                .hover(|s| s.bg(palette.panel))
                .child("Auto (Windows default)")
                .when(auto_selected, |d| d.child("✓"))
                .on_click(cx.listener(|v, _e, _w, cx| {
                    v.settings_popover = None;
                    v.update_settings(cx, |s| s.spell_language.clear());
                    {
                        let s = crate::ui::lock_shared(&v.shared);
                        if let Some(spell) = &s.spell {
                            spell.set_language(String::new());
                        }
                    }
                    v.invalidate_spellcheck(false);
                    cx.stop_propagation();
                    cx.notify();
                })),
        );
        for tag in avail_langs {
            let selected = settings.spell_language == tag;
            let tag_click = tag.clone();
            lang_items = lang_items.child(
                div()
                    .id(format!("spell-lang-{tag}"))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(palette.active_card).text_color(palette.accent)
                    })
                    .hover(|s| s.bg(palette.panel))
                    .child(tag.clone())
                    .when(selected, |d| d.child("✓"))
                    .on_click(cx.listener(move |v, _e, _w, cx| {
                        v.settings_popover = None;
                        let chosen = tag_click.clone();
                        v.update_settings(cx, |s| s.spell_language = chosen.clone());
                        {
                            let s = crate::ui::lock_shared(&v.shared);
                            if let Some(spell) = &s.spell {
                                spell.set_language(chosen);
                            }
                        }
                        v.invalidate_spellcheck(false);
                        cx.stop_propagation();
                        cx.notify();
                    })),
            );
        }
        let lang_list_wrap = div()
            .flex()
            .flex_row()
            .items_stretch()
            .w_full()
            .max_h(px(260.0))
            .child(lang_items)
            .child(settings_vertical_scrollbar(
                SettingsScrollbarTarget::LanguagePopover,
                self.lang_list_scroll_handle.clone(),
                self.settings_scrollbar_hover == Some(SettingsScrollbarTarget::LanguagePopover),
                self.settings_scrollbar_drag
                    .is_some_and(|d| d.target == SettingsScrollbarTarget::LanguagePopover),
                palette,
                cx,
            ));
        let lang_popover = popover_panel(OverlayId::LanguagePopover, lang_list_wrap, palette, cx);
        body = body.child(settings_popover_row(
            PopoverRowSpec {
                id: "set-spell-language",
                label: "Dictionary language",
                value: lang_display,
                open: self.settings_popover == Some(SettingsPopover::Language),
                overlay: OverlayId::LanguagePopover,
                anchor_bounds: self.spell_language_row_bounds,
                popover: lang_popover,
                tooltips: settings.tooltips,
                disabled_reason: spell_gate,
            },
            palette,
            cx,
        ));
        let mut spell_sub = div()
            .flex()
            .flex_col()
            .gap_1()
            .pl(px(14.0))
            .border_l_1()
            .border_color(palette.border);
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-skip-code-files",
            "Skip code & config files",
            "Automatically pause spell check in .rs, .json, .toml, .log, .ini, and other source files",
            settings.spell_skip_code_files,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_skip_code_files;
                v.update_settings(cx, |s| s.spell_skip_code_files = !cur);
                v.invalidate_spellcheck(true);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-ignore-urls",
            "Ignore URLs, emails & file paths",
            "Skip web links, email addresses, and Windows/Unix paths",
            settings.spell_ignore_urls_paths,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_ignore_urls_paths;
                v.update_settings(cx, |s| s.spell_ignore_urls_paths = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-ignore-code",
            "Ignore code identifiers & numbers",
            "Skip snake_case, camelCase, PascalCase, hex literals, and words with digits",
            settings.spell_ignore_code_tokens,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_ignore_code_tokens;
                v.update_settings(cx, |s| s.spell_ignore_code_tokens = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-ignore-caps",
            "Ignore ALL-CAPS acronyms",
            "Skip uppercase abbreviations such as GPUI, CRLF, and UTF",
            settings.spell_ignore_all_caps,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_ignore_all_caps;
                v.update_settings(cx, |s| s.spell_ignore_all_caps = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-repeated",
            "Flag repeated words",
            "Underline consecutive duplicate words such as \"the the\" with one-click removal",
            settings.spell_check_repeated_words,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_check_repeated_words;
                v.update_settings(cx, |s| s.spell_check_repeated_words = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-double-cap",
            "Flag double-capitalization typos",
            "Detect accidental double capitals like \"THis\" or \"WIndows\"",
            settings.spell_check_double_caps,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_check_double_caps;
                v.update_settings(cx, |s| s.spell_check_double_caps = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-sentence-cap",
            "Flag lowercase sentence starts",
            "Highlight lowercase words starting a new sentence after . ! or ?",
            settings.spell_check_sentence_caps,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_check_sentence_caps;
                v.update_settings(cx, |s| s.spell_check_sentence_caps = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        spell_sub = spell_sub.child(toggle_row_with_disabled(
            "set-spell-spacing",
            "Flag spacing & punctuation typos",
            "Detect double spaces between words and stray spaces before , ; : ! ?",
            settings.spell_check_spacing,
            spell_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().spell_check_spacing;
                v.update_settings(cx, |s| s.spell_check_spacing = !cur);
                v.invalidate_spellcheck(false);
                cx.notify();
            },
        ));
        body = body.child(spell_sub);

        // Auto-Correct — strictly gated on Spell Check.
        body = body.child(sub_label("AUTO-CORRECT"));
        let ac_master_gate =
            (!settings.spellcheck).then_some("Turn on Spell Check to enable Auto-Correct");
        body = body.child(toggle_row_with_disabled(
            "set-autocorrect",
            "Auto-Correct",
            "Fix mistyped words at word boundaries (Ctrl+Z undoes the fix together with the word)",
            settings.autocorrect,
            ac_master_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                if !v.settings().spellcheck {
                    return;
                }
                let cur = v.settings().autocorrect;
                v.update_settings(cx, |s| s.autocorrect = !cur);
                cx.notify();
            },
        ));
        let ac_sub_gate = if !settings.spellcheck {
            Some("Turn on Spell Check to enable Auto-Correct")
        } else if !settings.autocorrect {
            Some("Turn on Auto-Correct to configure rules")
        } else {
            None
        };
        let mut ac_sub = div()
            .flex()
            .flex_col()
            .gap_1()
            .pl(px(14.0))
            .border_l_1()
            .border_color(palette.border);
        ac_sub = ac_sub.child(toggle_row_with_disabled(
            "set-ac-double-cap",
            "Fix double-capitalization typos",
            "Automatically turn \"THis \" into \"This \" as you type",
            settings.autocorrect_double_caps,
            ac_sub_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().autocorrect_double_caps;
                v.update_settings(cx, |s| s.autocorrect_double_caps = !cur);
                cx.notify();
            },
        ));
        ac_sub = ac_sub.child(toggle_row_with_disabled(
            "set-ac-sentence-cap",
            "Capitalize sentence starts & standalone \"i\"",
            "Auto-capitalize \"i\" to \"I\" and lowercase words after . ! ?",
            settings.autocorrect_sentence_caps,
            ac_sub_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().autocorrect_sentence_caps;
                v.update_settings(cx, |s| s.autocorrect_sentence_caps = !cur);
                cx.notify();
            },
        ));
        ac_sub = ac_sub.child(toggle_row_with_disabled(
            "set-ac-repeated",
            "Remove accidental repeated words",
            "Automatically collapse \"the the \" to \"the \" on space",
            settings.autocorrect_repeated_words,
            ac_sub_gate,
            settings.tooltips,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().autocorrect_repeated_words;
                v.update_settings(cx, |s| s.autocorrect_repeated_words = !cur);
                cx.notify();
            },
        ));
        body = body.child(ac_sub);

        // Session & recent.
        body = body.child(section_header(
            "reset-session",
            "Session & recent files",
            false,
            settings.is_session_default(),
            cx,
            |v, _w, cx| {
                let was_remember = v.settings().remember_session;
                v.update_settings(cx, Settings::reset_session);
                if !was_remember && v.settings().remember_session {
                    v.save_session_all_async(cx);
                }
                cx.notify();
            },
        ));
        body = body.child(toggle_row(
            "set-remember",
            "Remember open tabs and unsaved work",
            "Restore tabs, cursor, scroll, and unsaved edits on restart",
            settings.remember_session,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().remember_session;
                v.update_settings(cx, |s| s.remember_session = !cur);
                if cur {
                    let s = crate::ui::lock_shared(&v.shared);
                    let _ = s.store.clear_session();
                } else {
                    v.save_session_all_async(cx);
                }
                cx.notify();
            },
        ));
        body = body.child(toggle_row(
            "set-recent-enabled",
            "Keep recent files",
            "Show recent files in the File menu",
            settings.recent_enabled,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().recent_enabled;
                v.update_settings(cx, |s| s.recent_enabled = !cur);
                cx.notify();
            },
        ));

        // Opening files.
        body = body.child(section_header(
            "reset-opening",
            "Opening files",
            false,
            settings.is_opening_default(),
            cx,
            |v, _w, cx| {
                v.update_settings(cx, Settings::reset_opening);
                cx.notify();
            },
        ));
        body = body.child(segmented_row(
            "open-mode",
            &[
                (
                    "new-tab",
                    "Open in new tab",
                    settings.open_mode == OpenMode::NewTab,
                ),
                (
                    "new-window",
                    "Open in new window",
                    settings.open_mode == OpenMode::NewWindow,
                ),
            ],
            palette,
            cx,
            |v, id, _w, cx| {
                let mode = if id == "new-window" {
                    OpenMode::NewWindow
                } else {
                    OpenMode::NewTab
                };
                v.update_settings(cx, |s| s.open_mode = mode);
                cx.notify();
            },
        ));

        // New tab defaults.
        body = body.child(section_header(
            "reset-new-tab",
            "New tab defaults",
            false,
            settings.is_new_tab_default(),
            cx,
            |v, _w, cx| {
                v.update_settings(cx, Settings::reset_new_tab);
                cx.notify();
            },
        ));
        body = body.child(sub_label("Encoding"));
        let encoding_buttons: Vec<(&str, &str, bool)> = Encoding::all()
            .iter()
            .map(|e| (encoding_id(*e), e.label(), settings.default_encoding == *e))
            .collect();
        body = body.child(segmented_row(
            "default-encoding",
            &encoding_buttons,
            palette,
            cx,
            |v, id, _w, cx| {
                let encoding = encoding_from_id(id);
                v.update_settings(cx, |s| s.default_encoding = encoding);
                cx.notify();
            },
        ));
        body = body.child(sub_label("Line ending"));
        let eol_buttons: Vec<(&str, &str, bool)> = LineEnding::all()
            .iter()
            .map(|e| (eol_id(*e), e.label(), settings.default_eol == *e))
            .collect();
        body = body.child(segmented_row(
            "default-eol",
            &eol_buttons,
            palette,
            cx,
            |v, id, _w, cx| {
                let eol = eol_from_id(id);
                v.update_settings(cx, |s| s.default_eol = eol);
                cx.notify();
            },
        ));

        // Editing.
        body = body.child(section_header(
            "reset-editing",
            "Editing",
            false,
            settings.is_editing_default(),
            cx,
            |v, w, cx| {
                v.update_settings(cx, Settings::reset_editing);
                v.reset_scroll_row_skip();
                v.clamp_scroll(Some(w), cx);
                cx.notify();
            },
        ));
        body = body.child(toggle_row(
            "set-wrap",
            "Word wrap",
            "Wrap long lines to fit the window",
            settings.word_wrap,
            palette,
            cx,
            |v, w, cx| v.toggle_word_wrap(w, cx),
        ));
        body = body.child(toggle_row(
            "set-line-numbers",
            "Line numbers",
            "Show logical line numbers along the left edge",
            settings.line_numbers,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().line_numbers;
                v.update_settings(cx, |s| s.line_numbers = !cur);
                cx.notify();
            },
        ));
        body = body.child(toggle_row(
            "set-highlight-line",
            "Highlight current line",
            "Subtly tint the line containing the caret",
            settings.highlight_current_line,
            palette,
            cx,
            |v, _w, cx| {
                let cur = v.settings().highlight_current_line;
                v.update_settings(cx, |s| s.highlight_current_line = !cur);
                cx.notify();
            },
        ));

        // Layout.
        body = body.child(section_header(
            "reset-layout",
            "Layout",
            false,
            settings.is_layout_default(),
            cx,
            |v, _w, cx| {
                v.sidebar_collapsed = false;
                v.sidebar_width = DEFAULT_SIDEBAR_WIDTH;
                v.update_settings(cx, Settings::reset_layout);
                cx.notify();
            },
        ));
        body = body.child(sub_label("Tab bar"));
        body = body.child(segmented_row(
            "tab-bar",
            &tab_bar_buttons(settings.top_tab_bar),
            palette,
            cx,
            |v, id, _w, cx| {
                let top = id == "top";
                if v.settings().top_tab_bar == top {
                    return;
                }
                // Leaving top-tab mode must show the sidebar, or the tab
                // list would become invisible (same rule as Ctrl+B).
                v.sidebar_collapsed = false;
                v.update_settings(cx, |s| {
                    s.top_tab_bar = top;
                    s.sidebar_collapsed = false;
                });
                cx.notify();
            },
        ));

        // Font.
        body = body.child(section_header(
            "reset-font",
            "Font",
            false,
            settings.is_font_default(),
            cx,
            |v, w, cx| {
                v.settings_popover = None;
                v.update_settings(cx, Settings::reset_font);
                v.reset_scroll_row_skip();
                v.clamp_scroll(Some(w), cx);
                cx.notify();
            },
        ));
        let families = {
            let s = crate::ui::lock_shared(&self.shared);
            s.font_families()
        };
        // One-shot on open: bring the selected family into view without
        // fighting the user's own scrolling afterwards.
        if self.settings_popover == Some(SettingsPopover::Font) && !self.font_popover_scrolled {
            if let Some(idx) = families.iter().position(|f| f == &settings.font_family) {
                self.font_list_scroll_handle.scroll_to_item(idx);
            }
            self.font_popover_scrolled = true;
        }
        let mut font_list = div()
            .id("font-popover-list")
            .track_scroll(&self.font_list_scroll_handle)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(px(280.0))
            .pr(px(2.0))
            .overflow_scroll();
        for fam in families.iter() {
            let selected = fam == &settings.font_family;
            let fam_c = fam.clone();
            let mut item = div()
                .id(format!("font-family-{fam}"))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .hover(|s| s.bg(palette.panel).text_color(palette.text))
                .child(div().min_w_0().truncate().child(fam.clone()))
                .when(selected, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(palette.accent)
                            .child("✓"),
                    )
                })
                .on_click(cx.listener(move |v, _e, _w, cx| {
                    cx.stop_propagation();
                    let f = fam_c.clone();
                    v.update_settings(cx, |s| s.font_family = f);
                    v.settings_popover = None;
                    cx.notify();
                }));
            if selected {
                item = item.bg(palette.panel).text_color(palette.accent);
            }
            font_list = font_list.child(item);
        }
        let font_list_wrap = div()
            .flex()
            .flex_row()
            .items_stretch()
            .w_full()
            .max_h(px(280.0))
            .child(font_list)
            .child(settings_vertical_scrollbar(
                SettingsScrollbarTarget::FontPopover,
                self.font_list_scroll_handle.clone(),
                self.settings_scrollbar_hover == Some(SettingsScrollbarTarget::FontPopover),
                self.settings_scrollbar_drag
                    .is_some_and(|d| d.target == SettingsScrollbarTarget::FontPopover),
                palette,
                cx,
            ));
        let font_popover = popover_panel(OverlayId::FontPopover, font_list_wrap, palette, cx);
        body = body.child(settings_popover_row(
            PopoverRowSpec {
                id: "font-family-row",
                label: "Family",
                value: settings.font_family.clone(),
                open: self.settings_popover == Some(SettingsPopover::Font),
                overlay: OverlayId::FontPopover,
                anchor_bounds: self.font_family_row_bounds,
                popover: font_popover,
                tooltips: settings.tooltips,
                disabled_reason: None,
            },
            palette,
            cx,
        ));

        let style_options: [(&str, &str); 4] = [
            ("Regular", "Regular"),
            ("Italic", "Italic"),
            ("Bold", "Bold"),
            ("Bold Italic", "Bold Italic"),
        ];
        let mut style_list = div().id("style-popover-list").flex().flex_col();
        for (idx, (_id, label)) in style_options.iter().enumerate() {
            let selected = settings.font_style == *label;
            let label_c = (*label).to_owned();
            let mut item = div()
                .id(format!("font-style-{idx}"))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .hover(|s| s.bg(palette.panel).text_color(palette.text))
                .child(label_c.clone())
                .when(selected, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.0))
                            .text_color(palette.accent)
                            .child("✓"),
                    )
                })
                .on_click(cx.listener(move |v, _e, _w, cx| {
                    cx.stop_propagation();
                    let l = label_c.clone();
                    v.update_settings(cx, |s| s.font_style = l);
                    v.settings_popover = None;
                    cx.notify();
                }));
            if selected {
                item = item.bg(palette.panel).text_color(palette.accent);
            }
            style_list = style_list.child(item);
        }
        let style_popover = popover_panel(OverlayId::StylePopover, style_list, palette, cx);
        body = body.child(settings_popover_row(
            PopoverRowSpec {
                id: "font-style-row",
                label: "Style",
                value: settings.font_style.clone(),
                open: self.settings_popover == Some(SettingsPopover::Style),
                overlay: OverlayId::StylePopover,
                anchor_bounds: self.font_style_row_bounds,
                popover: style_popover,
                tooltips: settings.tooltips,
                disabled_reason: None,
            },
            palette,
            cx,
        ));

        // Size: interactive range slider (click/drag), wheel step, fine -/+
        // buttons (Shift+click for ±4 pt), and quick presets.
        body = body.child(sub_label("Size"));
        let size = settings.font_size;
        let step =
            |id: &'static str, label: &'static str, delta: f32, cx: &mut Context<RootView>| {
                div()
                    .id(id)
                    .flex_none()
                    .w(px(28.0))
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_md()
                    .bg(palette.card)
                    .border_1()
                    .border_color(palette.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(palette.menu))
                    .when(tooltips_detailed, |d| {
                        d.tooltip(move |_w, cx| {
                            crate::ui::tooltip::tip(
                                "Click for ±1 pt · Shift+click for ±4 pt",
                                palette,
                                cx,
                            )
                        })
                    })
                    .child(label)
                    .on_click(cx.listener(move |v, e: &gpui::ClickEvent, w, cx| {
                        let cur = v.settings().font_size;
                        let mult = if e.modifiers().shift { 4.0 } else { 1.0 };
                        v.update_settings(cx, |s| {
                            s.font_size = (cur + delta * mult).clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
                        });
                        v.reset_scroll_row_skip();
                        v.clamp_scroll(Some(w), cx);
                        cx.notify();
                    }))
            };
        let slider_ratio =
            ((size - FONT_SIZE_MIN) / (FONT_SIZE_MAX - FONT_SIZE_MIN)).clamp(0.0, 1.0);
        let slider_entity = cx.entity();
        let slider_track = div()
            .id("font-size-slider")
            .relative()
            .flex_1()
            .min_w(px(140.0))
            .h(px(28.0))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &gpui::MouseDownEvent, w, cx| {
                    cx.stop_propagation();
                    v.font_size_dragging = true;
                    if let Some(bounds) = v.font_size_slider_bounds {
                        v.apply_font_size_from_slider_x(e.position.x, bounds, w, cx);
                    }
                }),
            )
            .child(
                // Full track rail
                div()
                    .relative()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .bg(palette.border)
                    .child(
                        // Filled accent portion
                        div()
                            .h_full()
                            .w(gpui::relative(slider_ratio))
                            .rounded_full()
                            .bg(palette.accent),
                    ),
            )
            .child(
                // Thumb aligned to ratio
                div()
                    .absolute()
                    .top(px(7.0))
                    .left(gpui::relative(slider_ratio))
                    .ml(px(-7.0))
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded_full()
                    .bg(palette.accent)
                    .border_2()
                    .border_color(palette.bg),
            )
            .child(
                canvas(
                    |bounds, _w, _cx| bounds,
                    move |bounds, _, _w, cx| {
                        slider_entity.update(cx, |v, _cx| v.font_size_slider_bounds = Some(bounds));
                    },
                )
                .absolute()
                .inset_0(),
            );
        let size_controls = div()
            .id("font-size-controls")
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .child(step("font-size-minus", "−", -1.0, cx))
            .child(slider_track)
            .child(step("font-size-plus", "+", 1.0, cx))
            .child(
                div()
                    .flex_none()
                    .w(px(48.0))
                    .text_right()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{} pt", size as i32)),
            );
        let mut preset_row = div().flex().flex_row().flex_wrap().items_center().gap_2();
        for preset in [9.0_f32, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 24.0, 32.0] {
            let selected = (size - preset).abs() < 0.01;
            let label = format!("{}", preset as i32);
            let mut chip = div()
                .id(format!("font-size-preset-{label}"))
                .flex_none()
                .px_2()
                .py_1()
                .rounded_md()
                .text_size(px(12.0))
                .cursor_pointer()
                .border_1()
                .hover(|s| s.bg(palette.menu))
                .child(label)
                .on_click(cx.listener(move |v, _e, w, cx| {
                    v.update_settings(cx, |s| s.font_size = preset);
                    v.reset_scroll_row_skip();
                    v.clamp_scroll(Some(w), cx);
                    cx.notify();
                }));
            chip = if selected {
                chip.bg(palette.accent)
                    .border_color(palette.accent)
                    .text_color(palette.bg)
            } else {
                chip.bg(palette.card)
                    .border_color(palette.border)
                    .text_color(palette.text_dim)
            };
            preset_row = preset_row.child(chip);
        }
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(size_controls)
                .child(preset_row),
        );

        // Live preview.
        let mut preview = div()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg)
            .p_3()
            .font_family(gpui::SharedString::from(settings.font_family.clone()))
            .text_size(px(self.font_size_px()))
            .child("The quick brown fox jumps over the lazy dog. 1234567890");
        if settings.font_style.contains("Bold") {
            preview = preview.font_weight(FontWeight::BOLD);
        }
        if settings.font_style.contains("Italic") {
            preview = preview.italic();
        }
        body = body.child(preview);

        // Appearance.
        body = body.child(section_header(
            "reset-appearance",
            "Appearance",
            false,
            settings.is_appearance_default(),
            cx,
            |v, _w, cx| {
                v.update_settings(cx, Settings::reset_appearance);
                cx.notify();
            },
        ));
        body = body.child(sub_label("Palette"));
        let style_buttons: Vec<(&str, &str, bool)> = ThemeStyle::all()
            .iter()
            .map(|s| (style_id(*s), s.label(), settings.theme_style == *s))
            .collect();
        body = body.child(segmented_row(
            "theme-style",
            &style_buttons,
            palette,
            cx,
            |v, id, _w, cx| {
                let style = match id {
                    "lagoon" => ThemeStyle::Lagoon,
                    "rose" => ThemeStyle::Rose,
                    "system" => ThemeStyle::System,
                    _ => ThemeStyle::Scintilla,
                };
                if v.settings().theme_style == style {
                    return;
                }
                v.update_settings(cx, |s| {
                    s.theme_style = style;
                    if !style.supports_oled() && s.theme == ThemeKind::Oled {
                        s.theme = ThemeKind::Dark;
                    }
                });
                cx.notify();
            },
        ));
        body = body.child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_dim)
                .child(settings.theme_style.description()),
        );
        body = body.child(sub_label("Theme"));
        let oled_disabled = !settings.theme_style.supports_oled();
        let theme_buttons: Vec<(&str, &str, bool, Option<&str>)> = ThemeKind::all()
            .iter()
            .map(|k| {
                let disabled = if oled_disabled && *k == ThemeKind::Oled {
                    Some("OLED is not available with the System (Windows 11 Notepad) palette")
                } else {
                    None
                };
                let selected = disabled.is_none() && settings.theme == *k;
                (theme_id(*k), k.label(), selected, disabled)
            })
            .collect();
        body = body.child(segmented_row_with_disabled(
            "theme",
            &theme_buttons,
            settings.tooltips,
            palette,
            cx,
            |v, id, _w, cx| {
                let kind = match id {
                    "light" => ThemeKind::Light,
                    "oled" => ThemeKind::Oled,
                    "system" => ThemeKind::System,
                    _ => ThemeKind::Dark,
                };
                if kind == ThemeKind::Oled && !v.settings().theme_style.supports_oled() {
                    return;
                }
                if v.settings().theme == kind {
                    return;
                }
                v.update_settings(cx, |s| s.theme = kind);
                cx.notify();
            },
        ));
        body = body.child(sub_label("Tooltips"));
        let tooltip_buttons: Vec<(&str, &str, bool)> = TooltipMode::all()
            .iter()
            .map(|m| (tooltip_id(*m), m.label(), settings.tooltips == *m))
            .collect();
        body = body.child(segmented_row(
            "tooltips-mode",
            &tooltip_buttons,
            palette,
            cx,
            |v, id, _w, cx| {
                let mode = tooltip_from_id(id);
                if v.settings().tooltips == mode {
                    return;
                }
                v.update_settings(cx, |s| s.tooltips = mode);
                cx.notify();
            },
        ));
        body = body.child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_dim)
                .child(settings.tooltips.description()),
        );

        // Reset settings.
        body = body.child(section_title("Reset settings", false));
        let all_default = settings.is_all_default();
        let reset_actions = if self.settings_reset_armed && !all_default {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .id("settings-reset-confirm")
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .bg(palette.danger)
                        .text_color(palette.bg)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .child("Confirm reset")
                        .on_click(cx.listener(|v, _e, w, cx| {
                            v.settings_reset_armed = false;
                            v.settings_popover = None;
                            v.sidebar_collapsed = false;
                            v.sidebar_width = DEFAULT_SIDEBAR_WIDTH;
                            v.zoom = 1.0;
                            v.update_settings(cx, |s| *s = Settings::default());
                            {
                                let s = crate::ui::lock_shared(&v.shared);
                                if let Some(spell) = &s.spell {
                                    spell.set_language(String::new());
                                }
                            }
                            v.invalidate_spellcheck(false);
                            v.reset_scroll_row_skip();
                            v.clamp_scroll(Some(w), cx);
                            v.save_session_all_async(cx);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("settings-reset-cancel")
                        .flex_none()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .text_size(px(12.0))
                        .bg(palette.bg)
                        .border_1()
                        .border_color(palette.border)
                        .text_color(palette.text_dim)
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.menu).text_color(palette.text))
                        .child("Cancel")
                        .on_click(cx.listener(|v, _e, _w, cx| {
                            v.settings_reset_armed = false;
                            cx.notify();
                        })),
                )
        } else {
            let mut btn = div()
                .id("settings-reset-all")
                .flex_none()
                .px_3()
                .py_1()
                .rounded_md()
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .border_1()
                .child("Reset all settings");
            if all_default {
                btn = btn
                    .bg(palette.card)
                    .border_color(palette.border.opacity(0.45))
                    .text_color(palette.text_dim.opacity(0.38));
            } else {
                btn = btn
                    .bg(palette.bg)
                    .border_color(palette.border)
                    .text_color(palette.text)
                    .cursor_pointer()
                    .hover(|s| {
                        s.bg(palette.menu)
                            .border_color(palette.danger.opacity(0.75))
                            .text_color(palette.danger)
                    })
                    .on_click(cx.listener(|v, _e, _w, cx| {
                        v.settings_reset_armed = true;
                        cx.notify();
                    }));
            }
            div().flex().flex_row().items_center().child(btn)
        };
        let reset_card = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(palette.card)
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Restore all defaults"),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(palette.text_dim)
                            .child(
                                "Resets every preference — proofing, session behavior, layout, font, appearance, tooltips, and print setup — back to defaults. Open tabs, unsaved notes, and saved files are not touched.",
                            ),
                    ),
            )
            .child(reset_actions);
        body = body.child(reset_card);

        // About.
        body = body.child(section_title("About", false));
        let about_card = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(palette.card)
            .border_1()
            .border_color(palette.border)
            .child(div().text_size(px(13.0)).child(format!(
                "Scintilla {}",
                concat!("v", env!("CARGO_PKG_VERSION"))
            )))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.text_dim)
                    .child("Fast native plain-text notepad built with Rust & GPUI."),
            )
            .child(
                div()
                    .id("about-license-toggle")
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _e, _w, cx| {
                        v.license_open = true;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(palette.text_dim)
                            .child("License: MIT"),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_size(px(11.0))
                            .bg(palette.bg)
                            .border_1()
                            .border_color(palette.border)
                            .hover(|s| s.bg(palette.menu))
                            .child("View license"),
                    ),
            );
        body = body.child(about_card);

        col.child(
            div()
                .flex()
                .flex_row()
                .items_stretch()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(
                    div()
                        .id("settings-scroll")
                        .track_scroll(&self.settings_scroll_handle)
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_scroll()
                        .on_mouse_down(
                            MouseButton::Middle,
                            cx.listener(|v, e: &gpui::MouseDownEvent, w, cx| {
                                if v.middle_autoscroll.is_some() {
                                    v.stop_middle_autoscroll(cx);
                                } else if v.overlay_out_close.is_some_and(|(_, btn, pos)| {
                                    btn == MouseButton::Middle && pos == e.position
                                }) {
                                    // This middle-press just dismissed an open popover in
                                    // Capture phase; consume it without starting autoscroll.
                                    v.overlay_out_close = None;
                                } else if v.settings_popover.is_none()
                                    && !v.license_open
                                    && f32::from(v.settings_scroll_handle.max_offset().y) > 1.0
                                {
                                    v.start_middle_autoscroll(
                                        AutoscrollTarget::Settings,
                                        e.position,
                                        w,
                                        cx,
                                    );
                                }
                                cx.stop_propagation();
                            }),
                        )
                        .on_scroll(cx.listener(|v, _e: &gpui::ScrollEvent, _w, cx| {
                            // A popover anchored to a row goes stale the moment the
                            // list moves under it.
                            if v.settings_popover.is_some() {
                                v.settings_popover = None;
                                cx.notify();
                            }
                        }))
                        .child(
                            div().flex().flex_col().w_full().child(header).child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .justify_center()
                                    .w_full()
                                    .child(body),
                            ),
                        ),
                )
                .child(settings_vertical_scrollbar(
                    SettingsScrollbarTarget::SettingsPage,
                    self.settings_scroll_handle.clone(),
                    self.settings_scrollbar_hover == Some(SettingsScrollbarTarget::SettingsPage),
                    self.settings_scrollbar_drag
                        .is_some_and(|d| d.target == SettingsScrollbarTarget::SettingsPage),
                    palette,
                    cx,
                )),
        )
    }
}

/// Segmented Tab bar state (Top / Sidebar), derived from settings so it
/// stays in sync with Ctrl+B.
pub(crate) fn tab_bar_buttons(top_tab_bar: bool) -> [(&'static str, &'static str, bool); 2] {
    [
        ("top", "Top", top_tab_bar),
        ("sidebar", "Sidebar", !top_tab_bar),
    ]
}

fn theme_id(kind: ThemeKind) -> &'static str {
    match kind {
        ThemeKind::Light => "light",
        ThemeKind::Dark => "dark",
        ThemeKind::Oled => "oled",
        ThemeKind::System => "system",
    }
}

fn encoding_id(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Utf8 => "utf8",
        Encoding::Utf8Bom => "utf8-bom",
        Encoding::Utf16Le => "utf16-le",
        Encoding::Utf16Be => "utf16-be",
        Encoding::Windows1252 => "windows-1252",
    }
}

fn encoding_from_id(id: &str) -> Encoding {
    match id {
        "utf8-bom" => Encoding::Utf8Bom,
        "utf16-le" => Encoding::Utf16Le,
        "utf16-be" => Encoding::Utf16Be,
        "windows-1252" => Encoding::Windows1252,
        _ => Encoding::Utf8,
    }
}

fn eol_id(eol: LineEnding) -> &'static str {
    match eol {
        LineEnding::Crlf => "crlf",
        LineEnding::Lf => "lf",
    }
}

fn eol_from_id(id: &str) -> LineEnding {
    if id == "lf" {
        LineEnding::Lf
    } else {
        LineEnding::Crlf
    }
}

fn style_id(style: ThemeStyle) -> &'static str {
    match style {
        ThemeStyle::Scintilla => "scintilla",
        ThemeStyle::Lagoon => "lagoon",
        ThemeStyle::Rose => "rose",
        ThemeStyle::System => "system",
    }
}

fn tooltip_id(mode: TooltipMode) -> &'static str {
    match mode {
        TooltipMode::Standard => "standard",
        TooltipMode::Detailed => "detailed",
        TooltipMode::Off => "off",
    }
}

fn tooltip_from_id(id: &str) -> TooltipMode {
    match id {
        "detailed" => TooltipMode::Detailed,
        "off" => TooltipMode::Off,
        _ => TooltipMode::Standard,
    }
}
