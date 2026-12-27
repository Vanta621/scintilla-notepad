//! GPUI action bindings and command dispatch for `RootView`.

use std::path::PathBuf;

use gpui::{App, ClipboardItem, Context, Div, Entity, InteractiveElement, Window};

use super::super::root_view::{Banner, MenuKind, Nav, RootView, Stage};
use super::super::text_field::TextField;
use super::super::*;

impl RootView {
    pub(super) fn bind_root_actions(&self, mut root: Div, cx: &mut Context<Self>) -> Div {
        macro_rules! guarded {
            ($handler:expr) => {
                cx.listener(|v, e, w, cx| {
                    if v.pending_confirm.is_none() {
                        $handler(v, e, w, cx);
                    }
                })
            };
        }
        root = root
            .on_action(guarded!(Self::act_new_tab))
            .on_action(guarded!(Self::act_new_window))
            .on_action(guarded!(Self::act_open_file))
            .on_action(guarded!(Self::act_save))
            .on_action(guarded!(Self::act_save_as))
            .on_action(guarded!(Self::act_save_all))
            .on_action(guarded!(Self::act_print))
            .on_action(guarded!(Self::act_page_setup))
            .on_action(guarded!(Self::act_close_tab))
            .on_action(guarded!(Self::act_exit))
            .on_action(guarded!(Self::act_undo))
            .on_action(guarded!(Self::act_redo))
            .on_action(guarded!(Self::act_cut))
            .on_action(guarded!(Self::act_copy))
            .on_action(guarded!(Self::act_paste))
            .on_action(guarded!(Self::act_delete))
            .on_action(guarded!(Self::act_select_all))
            .on_action(guarded!(Self::act_backspace))
            .on_action(guarded!(Self::act_newline))
            .on_action(guarded!(Self::act_insert_tab))
            .on_action(guarded!(Self::act_dedent_lines))
            .on_action(guarded!(Self::act_move_line_up))
            .on_action(guarded!(Self::act_move_line_down))
            .on_action(guarded!(Self::act_duplicate_line))
            .on_action(guarded!(Self::act_delete_forward))
            .on_action(guarded!(Self::act_word_backspace))
            .on_action(guarded!(Self::act_word_delete))
            .on_action(guarded!(Self::act_find_open))
            .on_action(guarded!(Self::act_find_next))
            .on_action(guarded!(Self::act_find_prev))
            .on_action(guarded!(Self::act_replace_open))
            .on_action(guarded!(Self::act_goto))
            .on_action(guarded!(Self::act_time_date))
            .on_action(guarded!(Self::act_zoom_in))
            .on_action(guarded!(Self::act_zoom_out))
            .on_action(guarded!(Self::act_zoom_reset))
            .on_action(guarded!(Self::act_toggle_wrap))
            .on_action(guarded!(Self::act_toggle_line_numbers))
            .on_action(guarded!(Self::act_toggle_current_line_highlight))
            .on_action(guarded!(Self::act_toggle_always_on_top))
            .on_action(guarded!(Self::act_toggle_status))
            .on_action(guarded!(Self::act_toggle_sidebar))
            .on_action(guarded!(Self::act_next_tab))
            .on_action(guarded!(Self::act_prev_tab))
            .on_action(cx.listener(|v, _: &Tab1, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(0, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab2, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(1, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab3, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(2, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab4, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(3, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab5, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(4, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab6, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(5, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab7, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(6, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab8, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(7, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &Tab9, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_tab_n(8, cx);
                }
            }))
            .on_action(cx.listener(Self::act_back))
            .on_action(cx.listener(|v, _: &OpenFileMenu, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_menu(MenuKind::File, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &OpenEditMenu, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_menu(MenuKind::Edit, cx);
                }
            }))
            .on_action(cx.listener(|v, _: &OpenViewMenu, _w, cx| {
                if v.pending_confirm.is_none() {
                    v.act_menu(MenuKind::View, cx);
                }
            }))
            .on_action(cx.listener(Self::act_paragraph_up))
            .on_action(cx.listener(Self::act_paragraph_down))
            .on_action(cx.listener(Self::act_select_paragraph_up))
            .on_action(cx.listener(Self::act_select_paragraph_down))
            .on_action(cx.listener(Self::act_delete_to_line_start))
            .on_action(cx.listener(Self::act_delete_to_line_end))
            .on_action(cx.listener(Self::act_toggle_overwrite))
            .on_action(guarded!(Self::act_copy_path))
            .on_action(guarded!(Self::act_reopen_closed_tab))
            .on_action(cx.listener(Self::nav_left))
            .on_action(cx.listener(Self::nav_right))
            .on_action(cx.listener(Self::nav_up))
            .on_action(cx.listener(Self::nav_down))
            .on_action(cx.listener(Self::nav_home))
            .on_action(cx.listener(Self::nav_end))
            .on_action(cx.listener(Self::nav_page_up))
            .on_action(cx.listener(Self::nav_page_down))
            .on_action(cx.listener(Self::nav_screen_top))
            .on_action(cx.listener(Self::nav_screen_bottom))
            .on_action(cx.listener(Self::nav_select_screen_top))
            .on_action(cx.listener(Self::nav_select_screen_bottom))
            .on_action(cx.listener(Self::nav_word_left))
            .on_action(cx.listener(Self::nav_word_right))
            .on_action(cx.listener(Self::nav_doc_start))
            .on_action(cx.listener(Self::nav_doc_end))
            .on_action(cx.listener(Self::nav_select_left))
            .on_action(cx.listener(Self::nav_select_right))
            .on_action(cx.listener(Self::nav_select_up))
            .on_action(cx.listener(Self::nav_select_down))
            .on_action(cx.listener(Self::nav_select_home))
            .on_action(cx.listener(Self::nav_select_end))
            .on_action(cx.listener(Self::nav_select_page_up))
            .on_action(cx.listener(Self::nav_select_page_down))
            .on_action(cx.listener(Self::nav_select_word_left))
            .on_action(cx.listener(Self::nav_select_word_right))
            .on_action(cx.listener(Self::nav_select_doc_start))
            .on_action(cx.listener(Self::nav_select_doc_end));
        root
    }

    fn act_new_tab(&mut self, _: &NewTab, _w: &mut Window, cx: &mut Context<Self>) {
        self.new_tab(cx);
    }
    fn act_new_window(&mut self, _: &NewWindow, _w: &mut Window, cx: &mut Context<Self>) {
        let shared = self.shared.clone();
        let spec = Self::fresh_untitled_spec(&shared, Some(cx));
        super::super::root_view::open_app_window(cx, &shared, spec);
    }
    fn act_open_file(&mut self, _: &OpenFile, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu = None;
        self.pick_and_open(window, cx);
    }
    pub(super) fn pick_and_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open")
            .add_filter(
                "Text files",
                &["txt", "md", "rs", "log", "json", "toml", "csv"],
            )
            .add_filter("All files", &["*"]);
        // Start where the open document lives, when that folder exists.
        if let Some(parent) = self
            .active_tab()
            .and_then(|tab| tab.path.as_deref())
            .and_then(|path| path.parent())
            .filter(|parent| parent.is_dir())
        {
            dialog = dialog.set_directory(parent);
        }
        let Some(files) = dialog.pick_files() else {
            return;
        };
        let paths: Vec<PathBuf> = files;
        self.open_paths(paths, false, window, cx);
    }
    fn act_save(&mut self, _: &SaveFile, window: &mut Window, cx: &mut Context<Self>) {
        self.save_active(window, cx);
    }
    fn act_save_as(&mut self, _: &SaveAsFile, window: &mut Window, cx: &mut Context<Self>) {
        self.save_as_active(window, cx);
    }
    fn act_save_all(&mut self, _: &SaveAllFiles, window: &mut Window, cx: &mut Context<Self>) {
        self.save_all(window, cx);
    }
    fn act_print(&mut self, _: &PrintDocument, window: &mut Window, cx: &mut Context<Self>) {
        self.print_document(window, cx);
    }
    fn act_page_setup(&mut self, _: &PageSetup, window: &mut Window, cx: &mut Context<Self>) {
        self.page_setup(window, cx);
    }
    pub(super) fn act_close_tab(
        &mut self,
        _: &CloseTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.active_tab() else { return };
        let id = tab.id;
        self.close_tab_by_id(id, window, cx);
    }
    fn act_exit(&mut self, _: &ExitApp, window: &mut Window, cx: &mut Context<Self>) {
        if self.on_should_close(window, cx) {
            window.remove_window();
        }
    }
    /// The popover text field holding GPUI focus, if any. Edit
    /// commands route here before the document buffer so menu and
    /// keyboard act on the surface the user is actually typing in.
    pub(super) fn focused_field(&self, window: &Window, cx: &App) -> Option<Entity<TextField>> {
        for field in [&self.find_field, &self.replace_field, &self.goto_field] {
            if field.read(cx).focus_handle_clone().is_focused(window) {
                return Some(field.clone());
            }
        }
        None
    }

    pub(super) fn act_undo(&mut self, _: &UndoEdit, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        if let Some(field) = self.focused_field(w, cx) {
            field.update(cx, |f, cx| f.do_undo(w, cx));
            return;
        }
        let changed = self.active_tab_mut().is_some_and(|tab| tab.buffer.undo());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    pub(super) fn act_redo(&mut self, _: &RedoEdit, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        if let Some(field) = self.focused_field(w, cx) {
            field.update(cx, |f, cx| f.do_redo(w, cx));
            return;
        }
        let changed = self.active_tab_mut().is_some_and(|tab| tab.buffer.redo());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    pub(super) fn act_cut(&mut self, _: &CutEdit, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        if let Some(field) = self.focused_field(w, cx) {
            field.update(cx, |f, cx| f.do_cut(w, cx));
            return;
        }
        let has_selection = self
            .active_tab()
            .is_some_and(|tab| tab.buffer.has_selection());
        if !has_selection {
            return;
        }
        self.do_copy(cx);
        let _ = self
            .active_tab_mut()
            .is_some_and(|tab| tab.buffer.backspace());
        self.after_edit(w, cx, "");
    }
    fn do_copy(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let byte_len = tab.buffer.selected_byte_len();
        if byte_len == 0 {
            return;
        }
        let rope = tab.buffer.selected_rope();
        // Writing to Windows CF_UNICODETEXT needs ~1x UTF-8 String + ~2x
        // UTF-16 HGLOBAL (~3x selection bytes). Guard huge copies against OOM
        // while still keeping the zero-copy Rope ready for in-app paste.
        if byte_len >= 64 * 1024 * 1024
            && let Err(e) = crate::memory::ensure_fits((byte_len as u64).saturating_mul(3))
        {
            self.internal_clipboard = Some((clipboard_sequence_number(), rope));
            self.banner = Some(Banner::Error(format!(
                "Selection too large for Windows clipboard; copied for in-app paste only ({e})"
            )));
            cx.notify();
            return;
        }
        let text = rope.to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.internal_clipboard = Some((clipboard_sequence_number(), rope));
    }
    pub(super) fn act_copy(&mut self, _: &CopyEdit, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = self.focused_field(w, cx) {
            field.update(cx, |f, cx| f.do_copy(w, cx));
            return;
        }
        self.do_copy(cx);
    }
    pub(super) fn do_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        if let Some(field) = self.focused_field(window, cx) {
            field.update(cx, |f, cx| f.do_paste(window, cx));
            return;
        }
        let seq = clipboard_sequence_number();
        if let Some((saved_seq, rope)) = &self.internal_clipboard
            && *saved_seq == seq
            && (seq != 0 || cfg!(not(windows)))
        {
            let rope = rope.clone();
            if let Some(tab) = self.active_tab_mut() {
                tab.buffer.insert_rope(rope);
            }
            self.after_edit(window, cx, "");
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
            return;
        };
        if text.is_empty() {
            return;
        }
        if let Some(tab) = self.active_tab_mut() {
            let sel = tab.buffer.selection();
            tab.buffer.set_selection(sel.0, sel.1);
            tab.buffer.insert_text(&text);
        }
        self.after_edit(window, cx, &text);
    }
    fn act_paste(&mut self, _: &PasteEdit, w: &mut Window, cx: &mut Context<Self>) {
        self.do_paste(w, cx);
    }
    pub(super) fn act_delete(&mut self, _: &DeleteEdit, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        if let Some(field) = self.focused_field(w, cx) {
            field.update(cx, |f, cx| f.do_delete(w, cx));
            return;
        }
        let changed = self.active_tab_mut().is_some_and(|tab| tab.buffer.delete());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    pub(super) fn act_select_all(
        &mut self,
        _: &SelectAllEdit,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        if let Some(field) = self.focused_field(w, cx) {
            field.update(cx, |f, cx| f.do_select_all(w, cx));
            return;
        }
        if let Some(tab) = self.active_tab_mut() {
            let len = tab.buffer.len_chars();
            tab.buffer.set_selection(0, len);
        }
        cx.notify();
    }
    fn act_backspace(&mut self, _: &Backspace, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        let changed = self
            .active_tab_mut()
            .is_some_and(|tab| tab.buffer.backspace());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    fn act_newline(&mut self, _: &Newline, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.buffer.insert_text("\n");
        self.after_edit(w, cx, "\n");
        cx.notify();
    }
    fn act_insert_tab(&mut self, _: &InsertTab, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.buffer.indent_lines();
        self.after_edit(w, cx, "\t");
        cx.notify();
    }
    pub(crate) fn act_dedent_lines(
        &mut self,
        _: &DedentLines,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.buffer.dedent_lines() {
            self.after_edit(w, cx, "");
            cx.notify();
        }
    }
    pub(crate) fn act_move_line_up(
        &mut self,
        _: &MoveLineUp,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.buffer.move_lines_up() {
            self.after_edit(w, cx, "");
            cx.notify();
        }
    }
    pub(crate) fn act_move_line_down(
        &mut self,
        _: &MoveLineDown,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.buffer.move_lines_down() {
            self.after_edit(w, cx, "");
            cx.notify();
        }
    }
    pub(crate) fn act_duplicate_line(
        &mut self,
        _: &DuplicateLine,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.buffer.duplicate_selection_or_line();
        self.after_edit(w, cx, "");
        cx.notify();
    }
    pub(crate) fn act_toggle_line_numbers(
        &mut self,
        _: &ToggleLineNumbers,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.settings().line_numbers;
        self.update_settings(cx, |s| s.line_numbers = !cur);
        cx.notify();
    }
    pub(crate) fn act_toggle_current_line_highlight(
        &mut self,
        _: &ToggleCurrentLineHighlight,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.settings().highlight_current_line;
        self.update_settings(cx, |s| s.highlight_current_line = !cur);
        cx.notify();
    }
    pub(crate) fn act_toggle_always_on_top(
        &mut self,
        _: &ToggleAlwaysOnTop,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_always_on_top(w, cx);
    }
    fn act_delete_forward(&mut self, _: &DeleteForward, _w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        self.act_delete(&DeleteEdit, _w, cx);
    }
    fn act_word_backspace(&mut self, _: &WordBackspace, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        let changed = self
            .active_tab_mut()
            .is_some_and(|tab| tab.buffer.delete_word_before());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    fn act_word_delete(&mut self, _: &WordDeleteForward, w: &mut Window, cx: &mut Context<Self>) {
        if self.edit_blocked() {
            return;
        }
        let changed = self
            .active_tab_mut()
            .is_some_and(|tab| tab.buffer.delete_word_after());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    fn act_copy_path(&mut self, _: &CopyFilePath, _w: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab()
            && let Some(path) = &tab.path
        {
            let text = path.display().to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
    fn act_reopen_closed_tab(
        &mut self,
        _: &ReopenClosedTab,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reopen_closed_tab(cx);
    }
    fn act_select_paragraph_up(
        &mut self,
        _: &SelectParagraphUp,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Nav::ParagraphUp, true, w, cx);
    }
    fn act_select_paragraph_down(
        &mut self,
        _: &SelectParagraphDown,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Nav::ParagraphDown, true, w, cx);
    }
    fn act_delete_to_line_start(
        &mut self,
        _: &DeleteToLineStart,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let changed = self
            .active_tab_mut()
            .is_some_and(|tab| tab.buffer.delete_to_line_start());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    fn act_delete_to_line_end(
        &mut self,
        _: &DeleteToLineEnd,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        let changed = self
            .active_tab_mut()
            .is_some_and(|tab| tab.buffer.delete_to_line_end());
        if changed {
            self.after_edit(w, cx, "");
        }
    }
    fn act_toggle_overwrite(
        &mut self,
        _: &ToggleOverwrite,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked() {
            return;
        }
        if let Some(tab) = self.active_tab_mut() {
            tab.buffer.toggle_overwrite();
        }
        cx.notify();
    }
    fn act_find_open(&mut self, _: &FindOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(false, window, cx);
    }
    fn act_replace_open(&mut self, _: &ReplaceOpen, window: &mut Window, cx: &mut Context<Self>) {
        self.open_find(true, window, cx);
    }
    pub(super) fn act_find_next(
        &mut self,
        _: &FindNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Stepping never moves focus to the editor: the find field
        // keeps focus (and the document caret stays absent), as in
        // Windows Notepad. The goto field owns arrows instead.
        if self
            .focused_field(window, cx)
            .is_some_and(|f| f.entity_id() == self.goto_field.entity_id())
        {
            self.goto_step(1, window, cx);
            return;
        }
        if !self.find_open {
            self.open_find(false, window, cx);
        }
        self.find_step(true, window, cx);
    }
    pub(super) fn act_find_prev(
        &mut self,
        _: &FindPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .focused_field(window, cx)
            .is_some_and(|f| f.entity_id() == self.goto_field.entity_id())
        {
            self.goto_step(-1, window, cx);
            return;
        }
        if !self.find_open {
            self.open_find(false, window, cx);
        }
        self.find_step(false, window, cx);
    }
    fn act_goto(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        self.open_goto(window, cx);
    }
    fn act_time_date(&mut self, _: &TimeDateInsert, w: &mut Window, cx: &mut Context<Self>) {
        self.insert_time_date(w, cx);
    }
    pub(super) fn act_zoom_in(&mut self, _: &ZoomIn, w: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom + 0.1, w, cx);
    }
    pub(super) fn act_zoom_out(&mut self, _: &ZoomOut, w: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom - 0.1, w, cx);
    }
    pub(super) fn act_zoom_reset(&mut self, _: &ZoomReset, w: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(1.0, w, cx);
    }
    pub(super) fn act_toggle_wrap(
        &mut self,
        _: &ToggleWrap,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_word_wrap(w, cx);
    }
    pub(super) fn act_toggle_status(
        &mut self,
        _: &ToggleStatusBar,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = self.settings().status_bar;
        self.update_settings(cx, |s| s.status_bar = !cur);
        cx.notify();
    }
    fn act_toggle_sidebar(&mut self, _: &ToggleSidebar, _w: &mut Window, cx: &mut Context<Self>) {
        self.toggle_sidebar(cx);
    }
    fn act_next_tab(&mut self, _: &NextTab, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            self.set_active_tab((self.active + 1) % self.tabs.len(), cx);
        }
    }
    fn act_prev_tab(&mut self, _: &PreviousTab, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            let prev = if self.active == 0 {
                self.tabs.len() - 1
            } else {
                self.active - 1
            };
            self.set_active_tab(prev, cx);
        }
    }
    fn act_tab_n(&mut self, n: usize, cx: &mut Context<Self>) {
        if n < self.tabs.len() {
            self.set_active_tab(n, cx);
        }
    }
    pub(super) fn act_confirm_save(
        &mut self,
        _: &ConfirmSave,
        _w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_confirm.is_some() {
            self.confirm_save(cx);
        }
    }
    fn act_back(&mut self, _: &BackToEditor, window: &mut Window, cx: &mut Context<Self>) {
        if self.middle_autoscroll.is_some() {
            self.stop_middle_autoscroll(cx);
            return;
        }
        if self.pending_confirm.take().is_some() {
            self.restore_editor_focus(window, cx);
            cx.notify();
            return;
        }
        if self.license_open {
            self.license_open = false;
            cx.notify();
            return;
        }
        if self.settings_popover.is_some() {
            self.settings_popover = None;
            cx.notify();
            return;
        }
        if self.context_menu.is_some() {
            self.context_menu = None;
            self.restore_editor_focus(window, cx);
            cx.notify();
            return;
        }
        if self.open_menu.is_some() {
            self.open_menu = None;
            self.recent_sub_open = false;
            self.restore_editor_focus(window, cx);
            cx.notify();
            return;
        }
        if self.status_menu.is_some() {
            self.status_menu = None;
            cx.notify();
            return;
        }
        if self.stage == Stage::Settings {
            self.stage = Stage::Editor;
            self.license_open = false;
            let fh = self.focus_handle.clone();
            window.focus(&fh, cx);
            cx.notify();
            return;
        }
        if self.goto_open {
            self.close_goto(window, cx);
        } else if self.find_open || self.replace_open {
            self.close_find(window, cx);
        } else {
            let fh = self.focus_handle.clone();
            window.focus(&fh, cx);
            cx.notify();
        }
    }
    pub(super) fn act_menu(&mut self, kind: MenuKind, cx: &mut Context<Self>) {
        self.context_menu = None;
        self.open_menu = if self.open_menu == Some(kind) {
            None
        } else {
            Some(kind)
        };
        if self.open_menu != Some(MenuKind::File) {
            self.recent_sub_open = false;
        }
        cx.notify();
    }

    fn act_paragraph_up(&mut self, _: &ParagraphUp, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::ParagraphUp, false, w, cx);
    }
    fn act_paragraph_down(&mut self, _: &ParagraphDown, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::ParagraphDown, false, w, cx);
    }
    fn nav_left(&mut self, _: &Left, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Left, false, w, cx);
    }
    fn nav_right(&mut self, _: &Right, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Right, false, w, cx);
    }
    fn nav_up(&mut self, _: &Up, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Up, false, w, cx);
    }
    fn nav_down(&mut self, _: &Down, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Down, false, w, cx);
    }
    fn nav_home(&mut self, _: &Home, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Home, false, w, cx);
    }
    fn nav_end(&mut self, _: &End, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::End, false, w, cx);
    }
    fn nav_page_up(&mut self, _: &PageUp, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::PageUp, false, w, cx);
    }
    fn nav_page_down(&mut self, _: &PageDown, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::PageDown, false, w, cx);
    }
    fn nav_screen_top(&mut self, _: &ScreenTop, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::ScreenTop, false, w, cx);
    }
    fn nav_screen_bottom(&mut self, _: &ScreenBottom, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::ScreenBottom, false, w, cx);
    }
    fn nav_select_screen_top(
        &mut self,
        _: &SelectScreenTop,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Nav::ScreenTop, true, w, cx);
    }
    fn nav_select_screen_bottom(
        &mut self,
        _: &SelectScreenBottom,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Nav::ScreenBottom, true, w, cx);
    }
    fn nav_word_left(&mut self, _: &WordLeft, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::WordLeft, false, w, cx);
    }
    fn nav_word_right(&mut self, _: &WordRight, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::WordRight, false, w, cx);
    }
    fn nav_doc_start(&mut self, _: &DocStart, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::DocStart, false, w, cx);
    }
    fn nav_doc_end(&mut self, _: &DocEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::DocEnd, false, w, cx);
    }
    fn nav_select_left(&mut self, _: &SelectLeft, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Left, true, w, cx);
    }
    fn nav_select_right(&mut self, _: &SelectRight, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Right, true, w, cx);
    }
    fn nav_select_up(&mut self, _: &SelectUp, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Up, true, w, cx);
    }
    fn nav_select_down(&mut self, _: &SelectDown, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Down, true, w, cx);
    }
    fn nav_select_home(&mut self, _: &SelectHome, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::Home, true, w, cx);
    }
    fn nav_select_end(&mut self, _: &SelectEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::End, true, w, cx);
    }
    fn nav_select_page_up(&mut self, _: &SelectPageUp, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::PageUp, true, w, cx);
    }
    fn nav_select_page_down(&mut self, _: &SelectPageDown, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::PageDown, true, w, cx);
    }
    fn nav_select_word_left(&mut self, _: &SelectWordLeft, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::WordLeft, true, w, cx);
    }
    fn nav_select_word_right(
        &mut self,
        _: &SelectWordRight,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate(Nav::WordRight, true, w, cx);
    }
    fn nav_select_doc_start(&mut self, _: &SelectDocStart, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::DocStart, true, w, cx);
    }
    fn nav_select_doc_end(&mut self, _: &SelectDocEnd, w: &mut Window, cx: &mut Context<Self>) {
        self.navigate(Nav::DocEnd, true, w, cx);
    }
}

#[cfg(windows)]
fn clipboard_sequence_number() -> u32 {
    // SAFETY: `GetClipboardSequenceNumber` is a stateless kernel counter read
    // with no pointer arguments or preconditions.
    unsafe { windows::Win32::System::DataExchange::GetClipboardSequenceNumber() }
}

#[cfg(not(windows))]
fn clipboard_sequence_number() -> u32 {
    0
}
