//! Minimal single-line text field (find/replace/go-to/settings inputs),
//! modelled on GPUI's official `input.rs` example, including native IME
//! via `EntityInputHandler`.

mod element;
mod ime;

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, FocusHandle, Focusable, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ShapedLine, SharedString, Window,
    div, prelude::*,
};
use unicode_segmentation::UnicodeSegmentation;

use element::FieldElement;

use super::{
    Backspace, CopyEdit, CutEdit, DeleteForward, End, Home, Left, PasteEdit, RedoEdit, Right,
    SelectAllEdit, SelectEnd, SelectHome, SelectLeft, SelectRight, SelectWordLeft, SelectWordRight,
    SubmitField, UndoEdit, WordBackspace, WordDeleteForward, WordLeft, WordRight,
};

fn char_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldGroup {
    Typing,
    Backspace,
    Delete,
    Ime,
    Other,
}

pub(super) enum ReplaceKind {
    Commit(Option<FieldGroup>),
    Mark(Option<Range<usize>>),
}

#[derive(Clone)]
struct FieldEdit {
    start: usize,
    removed: String,
    inserted: String,
    sel_before: Range<usize>,
    reversed_before: bool,
    group: FieldGroup,
}

pub struct TextField {
    pub(super) focus_handle: FocusHandle,
    pub(super) content: SharedString,
    pub(super) placeholder: SharedString,
    pub(super) selected_range: Range<usize>,
    pub(super) selection_reversed: bool,
    pub(super) marked_range: Option<Range<usize>>,
    pub(super) last_layout: Option<ShapedLine>,
    pub(super) last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    submit_requested: bool,
    undo_stack: Vec<FieldEdit>,
    redo_stack: Vec<FieldEdit>,
    group_broken: bool,
    numeric_only: bool,
    edit_rev: u64,
    pub(super) caret_visible: bool,
    blink_since: Instant,
    pub(super) blink_anchor: (u64, Range<usize>, bool),
}

impl TextField {
    pub fn new(focus_handle: FocusHandle, placeholder: impl Into<SharedString>) -> Self {
        Self {
            focus_handle,
            content: "".into(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            submit_requested: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            group_broken: false,
            numeric_only: false,
            edit_rev: 0,
            caret_visible: true,
            blink_since: Instant::now(),
            blink_anchor: (0, 0..0, false),
        }
    }

    pub(super) fn blink_anchor_now(&self, window: &Window) -> (u64, Range<usize>, bool) {
        (
            self.edit_rev,
            self.selected_range.clone(),
            self.focus_handle.is_focused(window) && window.is_window_active(),
        )
    }

    pub fn tick_blink(
        &mut self,
        period: Option<Duration>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = self.blink_anchor_now(window);
        if anchor != self.blink_anchor {
            self.blink_anchor = anchor;
            self.blink_since = Instant::now();
            if !self.caret_visible {
                self.caret_visible = true;
                cx.notify();
            }
            return;
        }
        if anchor.2 && self.selected_range.is_empty() {
            let next = crate::ui::editor::caret_blink_visible(self.blink_since.elapsed(), period);
            if next != self.caret_visible {
                self.caret_visible = next;
                cx.notify();
            }
        } else if !self.caret_visible {
            self.caret_visible = true;
        }
    }

    pub fn focus_handle_clone(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    pub fn text(&self) -> String {
        self.content.to_string()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.content = text.to_owned().into();
        self.edit_rev = self.edit_rev.wrapping_add(1);
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.group_broken = true;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_text("", window, cx);
    }

    /// Restrict all inserted text to ASCII digits (go-to-line field).
    pub fn set_numeric_only(&mut self, v: bool) {
        self.numeric_only = v;
    }

    pub fn take_submit(&mut self) -> bool {
        std::mem::take(&mut self.submit_requested)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn has_selection(&self) -> bool {
        !self.selected_range.is_empty()
    }

    fn record_edit(
        &mut self,
        start: usize,
        removed: &str,
        inserted: &str,
        sel_before: Range<usize>,
        reversed_before: bool,
        group: FieldGroup,
    ) {
        if removed.is_empty() && inserted.is_empty() {
            return;
        }
        self.redo_stack.clear();
        let merged = !self.group_broken
            && self.undo_stack.last_mut().is_some_and(|prev| {
                let ok = match group {
                    FieldGroup::Typing => {
                        prev.group == FieldGroup::Typing
                            && removed.is_empty()
                            && prev.start + prev.inserted.len() == start
                    }
                    FieldGroup::Backspace => {
                        prev.group == FieldGroup::Backspace
                            && inserted.is_empty()
                            && start + removed.len() == prev.start
                    }
                    FieldGroup::Delete => {
                        prev.group == FieldGroup::Delete
                            && inserted.is_empty()
                            && start == prev.start
                    }
                    FieldGroup::Ime => prev.group == FieldGroup::Ime && start == prev.start,
                    FieldGroup::Other => false,
                };
                if ok {
                    match group {
                        FieldGroup::Typing => prev.inserted.push_str(inserted),
                        FieldGroup::Backspace => {
                            prev.start = start;
                            prev.removed = format!("{removed}{}", prev.removed);
                        }
                        FieldGroup::Delete => prev.removed.push_str(removed),
                        FieldGroup::Ime => prev.inserted = inserted.to_owned(),
                        FieldGroup::Other => {}
                    }
                }
                ok
            });
        if !merged {
            self.undo_stack.push(FieldEdit {
                start,
                removed: removed.to_owned(),
                inserted: inserted.to_owned(),
                sel_before,
                reversed_before,
                group,
            });
        }
        self.group_broken = false;
    }

    pub fn do_undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.undo_stack.pop() else {
            return;
        };
        self.content = format!(
            "{}{}{}",
            &self.content[..edit.start],
            edit.removed,
            &self.content[edit.start + edit.inserted.len()..]
        )
        .into();
        self.edit_rev = self.edit_rev.wrapping_add(1);
        self.selected_range = edit.sel_before.clone();
        self.selection_reversed = edit.reversed_before;
        self.marked_range = None;
        self.redo_stack.push(edit);
        self.group_broken = true;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub fn do_redo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.redo_stack.pop() else {
            return;
        };
        self.content = format!(
            "{}{}{}",
            &self.content[..edit.start],
            edit.inserted,
            &self.content[edit.start + edit.removed.len()..]
        )
        .into();
        self.edit_rev = self.edit_rev.wrapping_add(1);
        let pos = edit.start + edit.inserted.len();
        self.selected_range = pos..pos;
        self.selection_reversed = false;
        self.marked_range = None;
        self.undo_stack.push(edit);
        self.group_broken = true;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    pub fn do_cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cut(&CutEdit, window, cx);
    }

    pub fn do_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.copy(&CopyEdit, window, cx);
    }

    pub fn do_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.paste(&PasteEdit, window, cx);
    }

    pub fn do_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.delete(&DeleteForward, window, cx);
    }

    pub fn do_select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_all(&SelectAllEdit, window, cx);
    }

    fn undo_edit(&mut self, _: &UndoEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.do_undo(window, cx);
    }

    fn redo_edit(&mut self, _: &RedoEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.do_redo(window, cx);
    }

    fn replace_inner(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        kind: ReplaceKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (group, mark, new_selected_range_utf16) = match kind {
            ReplaceKind::Commit(group) => (group, false, None),
            ReplaceKind::Mark(sel) => (Some(FieldGroup::Ime), true, sel),
        };
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let single: String = new_text
            .chars()
            .filter(|c| *c != '\n' && *c != '\r')
            .collect();
        let single: String = if self.numeric_only {
            single.chars().filter(|c| c.is_ascii_digit()).collect()
        } else {
            single
        };
        let removed: String = self.content[range.clone()].to_string();
        let sel_before = self.selected_range.clone();
        let reversed_before = self.selection_reversed;
        let cursor_before = self.cursor_offset();
        let marked_before = self.marked_range.is_some();
        let group = group.unwrap_or_else(|| {
            if mark || marked_before {
                FieldGroup::Ime
            } else if single.is_empty() {
                if cursor_before == range.end {
                    FieldGroup::Backspace
                } else if cursor_before == range.start {
                    FieldGroup::Delete
                } else {
                    FieldGroup::Other
                }
            } else if single.chars().count() == 1 && removed.is_empty() {
                FieldGroup::Typing
            } else {
                FieldGroup::Other
            }
        });
        self.content = format!(
            "{}{}{}",
            &self.content[..range.start],
            single,
            &self.content[range.end..]
        )
        .into();
        self.edit_rev = self.edit_rev.wrapping_add(1);
        let pos = range.start + single.len();
        if mark {
            self.marked_range = if single.is_empty() {
                None
            } else {
                Some(range.start..pos)
            };
            let ins_start_utf16 = self.offset_to_utf16(range.start);
            let ins_len_utf16 = single.encode_utf16().count();
            self.selected_range = new_selected_range_utf16
                .map(|sel| {
                    self.range_from_utf16(
                        &(ins_start_utf16 + sel.start.min(ins_len_utf16)
                            ..ins_start_utf16 + sel.end.min(ins_len_utf16)),
                    )
                })
                .unwrap_or_else(|| pos..pos);
            self.selection_reversed = false;
        } else {
            self.selected_range = pos..pos;
            self.selection_reversed = false;
            self.marked_range.take();
        }
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
        self.record_edit(
            range.start,
            &removed,
            &single,
            sel_before,
            reversed_before,
            group,
        );
        if group == FieldGroup::Typing
            && single.chars().count() == 1
            && single.chars().next().is_some_and(|c| c.is_whitespace())
            && let Some(prev) = self.undo_stack.last_mut()
            && prev.group == FieldGroup::Typing
        {
            prev.group = FieldGroup::Other;
        }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAllEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let origin = if self.selected_range.is_empty() {
            self.cursor_offset()
        } else {
            self.selected_range.start
        };
        self.move_to(self.word_left_offset(origin), window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        let origin = if self.selected_range.is_empty() {
            self.cursor_offset()
        } else {
            self.selected_range.end
        };
        self.move_to(self.word_right_offset(origin), window, cx);
    }

    fn select_word_left(
        &mut self,
        _: &SelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.word_left_offset(self.cursor_offset()), window, cx);
    }

    fn select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_to(self.word_right_offset(self.cursor_offset()), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    fn word_backspace(&mut self, _: &WordBackspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let target = self.word_left_offset(self.cursor_offset());
            if target == self.cursor_offset() {
                return;
            }
            let range = self.range_to_utf16(&(target..self.cursor_offset()));
            self.replace_inner(
                Some(range),
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        } else {
            self.replace_inner(
                None,
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        }
    }

    fn word_delete(&mut self, _: &WordDeleteForward, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let target = self.word_right_offset(self.cursor_offset());
            if target == self.cursor_offset() {
                return;
            }
            let range = self.range_to_utf16(&(self.cursor_offset()..target));
            self.replace_inner(
                Some(range),
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        } else {
            self.replace_inner(
                None,
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        }
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            let range = self.range_to_utf16(&(prev..self.cursor_offset()));
            self.replace_inner(
                Some(range),
                "",
                ReplaceKind::Commit(Some(FieldGroup::Backspace)),
                window,
                cx,
            );
        } else {
            self.replace_inner(
                None,
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        }
    }

    fn delete(&mut self, _: &DeleteForward, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            let range = self.range_to_utf16(&(self.cursor_offset()..next));
            self.replace_inner(
                Some(range),
                "",
                ReplaceKind::Commit(Some(FieldGroup::Delete)),
                window,
                cx,
            );
        } else {
            self.replace_inner(
                None,
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        }
    }

    fn submit(&mut self, _: &SubmitField, _window: &mut Window, cx: &mut Context<Self>) {
        self.submit_requested = true;
        cx.notify();
    }

    fn paste(&mut self, _: &PasteEdit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let single = text.replace(['\n', '\r'], " ");
            self.replace_inner(
                None,
                &single,
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        }
    }

    fn copy(&mut self, _: &CopyEdit, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &CutEdit, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_inner(
                None,
                "",
                ReplaceKind::Commit(Some(FieldGroup::Other)),
                window,
                cx,
            );
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.group_broken = true;
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.group_broken = true;
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    pub(super) fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    pub(super) fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    pub(super) fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        let prefix = &self.content[..offset.min(self.content.len())];
        prefix
            .grapheme_indices(true)
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.content.len());
        self.content[offset..]
            .grapheme_indices(true)
            .nth(1)
            .map(|(idx, _)| offset + idx)
            .unwrap_or(self.content.len())
    }

    fn word_left_offset(&self, offset: usize) -> usize {
        let chars: Vec<(usize, char)> = self.content.char_indices().collect();
        let mut p = self.content[..offset.min(self.content.len())]
            .chars()
            .count();
        while p > 0 && char_class(chars[p - 1].1) == 0 {
            p -= 1;
        }
        if p == 0 {
            return 0;
        }
        let cls = char_class(chars[p - 1].1);
        while p > 0 && char_class(chars[p - 1].1) == cls {
            p -= 1;
        }
        chars.get(p).map_or(self.content.len(), |(b, _)| *b)
    }

    fn word_right_offset(&self, offset: usize) -> usize {
        let chars: Vec<(usize, char)> = self.content.char_indices().collect();
        let mut p = self.content[..offset.min(self.content.len())]
            .chars()
            .count();
        if p < chars.len() && char_class(chars[p].1) == 0 {
            while p < chars.len() && char_class(chars[p].1) == 0 {
                p += 1;
            }
        }
        if p >= chars.len() {
            return self.content.len();
        }
        let cls = char_class(chars[p].1);
        while p < chars.len() && char_class(chars[p].1) == cls {
            p += 1;
        }
        chars.get(p).map_or(self.content.len(), |(b, _)| *b)
    }
}

impl Render for TextField {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .flex_1()
            .h_full()
            .min_w_0()
            .key_context("TextField")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::word_backspace))
            .on_action(cx.listener(Self::word_delete))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::undo_edit))
            .on_action(cx.listener(Self::redo_edit))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(FieldElement { field: cx.entity() })
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
