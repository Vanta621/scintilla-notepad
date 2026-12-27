//! Find, replace, and go-to-line logic for `RootView`.

use std::time::Instant;

use gpui::{Context, Window};

use crate::cancel::CancelOnDrop;
use crate::search::{self, FindOptions};

use super::{Banner, PendingFieldFocus, RootView};

/// Documents up to this size are searched in place when a step needs the
/// result at once; larger ones always search in the background.
const INLINE_SEARCH_BYTES: usize = 1024 * 1024;

/// What a running background search was started for.
pub struct FindJob {
    generation: u64,
    tab_id: u64,
    rev: u64,
    query: String,
    opts: FindOptions,
    _owner: CancelOnDrop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindAction {
    Step { forward: bool },
    ReplaceCurrent,
}

pub struct PendingFind {
    tab_id: u64,
    action: FindAction,
}

impl RootView {
    fn searches_inline(&self) -> bool {
        self.active_tab()
            .is_none_or(|t| t.buffer.len_bytes() <= INLINE_SEARCH_BYTES)
    }

    fn find_is_current(&self, query: &str) -> bool {
        self.active_tab()
            .is_none_or(|t| t.find_rev == t.rev && query == self.find_cached_query)
    }

    /// Progress text for the find bar while a large document is worked on.
    pub(crate) fn find_progress(&self) -> Option<&'static str> {
        if self.replace_all_job.is_some() {
            Some("Replacing…")
        } else if self.find_job.is_some() && !self.searches_inline() {
            Some("Searching…")
        } else {
            None
        }
    }

    /// Bring the active tab's matches up to date. Returns `false` when
    /// that takes a background search, which is then running.
    pub fn recompute_find(&mut self, cx: &mut Context<Self>) -> bool {
        let query = self.find_field.read(cx).text();
        if self.find_is_current(&query) {
            return true;
        }
        if !query.is_empty() && !self.searches_inline() {
            self.maybe_recompute_find_async(cx);
            return false;
        }
        let opts = self.find_opts;
        self.find_job = None;
        if let Some(tab) = self.active_tab() {
            let matches = search::find_all(&tab.buffer.snapshot(), &query, &opts);
            let (tab_id, rev) = (tab.id, tab.rev);
            self.set_find_result(tab_id, rev, query, matches);
        }
        true
    }

    fn set_find_result(
        &mut self,
        tab_id: u64,
        rev: u64,
        query: String,
        matches: Vec<(usize, usize)>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        tab.find_current = search::current_match(&matches, tab.buffer.cursor());
        tab.find_matches = matches;
        tab.find_rev = rev;
        self.find_cached_query = query;
    }

    pub(super) fn maybe_recompute_find_async(&mut self, cx: &mut Context<Self>) {
        let query = self.find_field.read(cx).text();
        if self.find_is_current(&query) {
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        let (tab_id, rev, opts) = (tab.id, tab.rev, self.find_opts);
        if self.find_job.as_ref().is_some_and(|job| {
            job.tab_id == tab_id && job.rev == rev && job.query == query && job.opts == opts
        }) {
            return;
        }
        let text = tab.buffer.snapshot();
        self.find_generation += 1;
        let generation = self.find_generation;
        let owner = CancelOnDrop::default();
        let cancel = owner.flag();
        let needle = query.clone();
        self.find_job = Some(FindJob {
            generation,
            tab_id,
            rev,
            query,
            opts,
            _owner: owner,
        });
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let matches = async_cx
                .background_executor()
                .spawn(async move { search::find_all_cancellable(&text, &needle, &opts, &cancel) })
                .await;
            async_cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| v.apply_find_result(generation, matches, cx));
                }
            });
        })
        .detach();
    }

    fn apply_find_result(
        &mut self,
        generation: u64,
        matches: Option<Vec<(usize, usize)>>,
        cx: &mut Context<Self>,
    ) {
        // A newer search replaced this one; its result is on the way.
        if self
            .find_job
            .as_ref()
            .is_none_or(|job| job.generation != generation)
        {
            return;
        }
        let Some(job) = self.find_job.take() else {
            return;
        };
        let current = self
            .tabs
            .iter()
            .any(|t| t.id == job.tab_id && t.rev == job.rev);
        if let (Some(matches), true) = (matches, current) {
            self.set_find_result(job.tab_id, job.rev, job.query, matches);
        } else if self.find_open || self.replace_open {
            self.maybe_recompute_find_async(cx);
        }
        cx.notify();
    }

    fn defer_find(&mut self, action: FindAction, cx: &mut Context<Self>) {
        self.pending_find = self.active_tab().map(|tab| PendingFind {
            tab_id: tab.id,
            action,
        });
        cx.notify();
    }

    /// Run a step or replace that waited for its search; called from the
    /// tick.
    pub(super) fn run_pending_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_find.take() else {
            return;
        };
        if self.active_tab().map(|t| t.id) != Some(pending.tab_id) {
            return;
        }
        let query = self.find_field.read(cx).text();
        if !self.find_is_current(&query) {
            self.maybe_recompute_find_async(cx);
            self.pending_find = Some(pending);
            return;
        }
        match pending.action {
            FindAction::Step { forward } => self.find_step(forward, window, cx),
            FindAction::ReplaceCurrent => self.replace_current(window, cx),
        }
    }

    fn move_to_match(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let Some(&(s, e)) = tab.find_matches.get(idx) else {
            return;
        };
        tab.find_current = Some(idx);
        tab.buffer.set_selection(s, e);
        self.reveal_range(s, e, window, cx);
        self.mark_session_dirty();
        cx.notify();
    }

    pub fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.recompute_find(cx) {
            self.defer_find(FindAction::Step { forward }, cx);
            return;
        }
        let Some(tab) = self.active_tab() else { return };
        if tab.find_matches.is_empty() {
            cx.notify();
            return;
        }
        let from = tab
            .find_current
            .and_then(|i| tab.find_matches.get(i))
            .map(|(s, _)| *s)
            .unwrap_or_else(|| tab.buffer.cursor());
        let next = if forward {
            search::find_next(&tab.find_matches, from, &self.find_opts)
                .or(tab.find_current.filter(|_| !self.find_opts.wrap_around))
        } else {
            search::find_previous(&tab.find_matches, from, &self.find_opts)
                .or(tab.find_current.filter(|_| !self.find_opts.wrap_around))
        };
        if let Some(idx) = next {
            self.move_to_match(idx, window, cx);
        }
    }

    pub fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        self.replace_open = replace;
        self.goto_open = false;
        self.pending_field_focus = Some(PendingFieldFocus::Find);
        let fh = self.find_field.read(cx).focus_handle_clone();
        window.focus(&fh, cx);
        cx.notify();
    }

    pub fn replace_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.recompute_find(cx) {
            self.defer_find(FindAction::ReplaceCurrent, cx);
            return;
        }
        let query = self.find_field.read(cx).text();
        let replacement = self.replace_field.read(cx).text();
        let opts = self.find_opts;
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let Some(cur) = tab.find_current else { return };
        let Some(&(s, e)) = tab.find_matches.get(cur) else {
            return;
        };
        let matched_text = tab.buffer.snapshot().slice(s..e).to_string();
        let expanded = search::expand_replacement(&matched_text, &query, &replacement, &opts);
        tab.buffer.set_selection(s, e);
        tab.buffer.insert_text(&expanded);
        tab.rev += 1;
        tab.refresh_dirty();
        tab.find_rev = u64::MAX;
        self.clamp_scroll(Some(window), cx);
        self.session_dirty_at = Some(Instant::now());
        cx.notify();
        self.find_step(true, window, cx);
    }

    pub fn replace_all_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.find_field.read(cx).text();
        let replacement = crate::buffer::to_lf(&self.replace_field.read(cx).text());
        let opts = self.find_opts;
        let inline = self.searches_inline();
        let Some(tab) = self.active_tab() else {
            return;
        };
        if query.is_empty() || self.replace_all_job.is_some() {
            return;
        }
        let (tab_id, rev) = (tab.id, tab.rev);
        let text = tab.buffer.snapshot();
        let owner = CancelOnDrop::default();
        let cancel = owner.flag();
        let work = move || {
            let matches = search::find_all_cancellable(&text, &query, &opts, &cancel)?;
            if matches.is_empty() {
                return None;
            }
            Some(search::replaced_with_opts(
                &text,
                &matches,
                &query,
                &replacement,
                &opts,
            ))
        };
        if inline {
            if let Some((text, caret)) = work() {
                self.apply_replace_all(tab_id, rev, text, caret, cx);
                self.clamp_scroll(Some(window), cx);
            }
            return;
        }
        self.replace_all_job = Some(owner);
        cx.notify();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let done = async_cx
                .background_executor()
                .spawn(async move { work() })
                .await;
            async_cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| {
                        v.replace_all_job = None;
                        if let Some((text, caret)) = done {
                            v.apply_replace_all(tab_id, rev, text, caret, cx);
                        }
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    }

    fn apply_replace_all(
        &mut self,
        tab_id: u64,
        rev: u64,
        text: ropey::Rope,
        caret: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.rev != rev {
            self.banner = Some(Banner::Error(
                "Replace All was not applied: the text changed while it ran.".to_owned(),
            ));
            cx.notify();
            return;
        }
        tab.buffer.apply_replaced(text, caret);
        tab.rev += 1;
        tab.refresh_dirty();
        tab.find_rev = u64::MAX;
        self.session_dirty_at = Some(Instant::now());
        cx.notify();
    }

    pub fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_open = true;
        self.find_open = false;
        self.replace_open = false;
        self.pending_field_focus = Some(PendingFieldFocus::Goto);
        let fh = self.goto_field.read(cx).focus_handle_clone();
        window.focus(&fh, cx);
        cx.notify();
    }

    /// Single exit path for the find/replace popover: Close button,
    /// Esc (`act_back`), and outside-click all land here.
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.find_open && !self.replace_open {
            return;
        }
        self.find_open = false;
        self.replace_open = false;
        if self.pending_field_focus == Some(PendingFieldFocus::Find) {
            self.pending_field_focus = None;
        }
        self.restore_editor_focus(window, cx);
        cx.notify();
    }

    /// Single exit path for the go-to-line popover, mirroring
    /// `close_find`.
    pub fn close_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.goto_open {
            return;
        }
        self.goto_open = false;
        if self.pending_field_focus == Some(PendingFieldFocus::Goto) {
            self.pending_field_focus = None;
        }
        self.restore_editor_focus(window, cx);
        cx.notify();
    }

    fn goto_to_line(&mut self, n: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let line = n
            .saturating_sub(1)
            .min(tab.buffer.line_count().saturating_sub(1));
        let pos = if tab.buffer.line_count() > 0 {
            tab.buffer
                .logical_lines(line, 1)
                .first()
                .map(|(_, _, start)| *start)
                .unwrap_or(0)
        } else {
            0
        };
        tab.buffer.collapse(pos);
        self.reveal_range(pos, pos, window, cx);
    }

    /// Stepper (↑/↓ buttons or arrow keys in the goto field): set the
    /// field to the target line and jump there immediately while
    /// keeping the popover open for repeated stepping.
    pub fn goto_step(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.goto_open {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let total = tab.buffer.line_count().max(1) as i32;
        let base = self
            .goto_field
            .read(cx)
            .text()
            .trim()
            .parse::<i32>()
            .unwrap_or_else(|_| tab.buffer.line_of_char_pub(tab.buffer.cursor()) as i32 + 1);
        let next = (base + delta).clamp(1, total) as usize;
        self.goto_field
            .update(cx, |f, cx| f.set_text(&next.to_string(), window, cx));
        self.goto_to_line(next, window, cx);
        cx.notify();
    }

    pub fn apply_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.goto_field.read(cx).text();
        let Ok(n) = text.trim().parse::<usize>() else {
            cx.notify();
            return;
        };
        self.goto_to_line(n, window, cx);
        self.goto_open = false;
        self.mark_session_dirty();
        cx.notify();
    }
}
