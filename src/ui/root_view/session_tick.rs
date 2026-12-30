//! Edit bookkeeping, session snapshots, periodic tick (IPC, spellcheck,
//! external file changes), and window close decisions.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::{Context, Window};
use ropey::Rope;

use crate::cancel::CancelOnDrop;
use crate::file_io;
use crate::ipc::IpcRequest;
use crate::session::{
    OpenMode, SNAPSHOT_IDLE, SNAPSHOT_MAX_IDLE_WAIT, SessionManifest, TabSnap, WindowSnap,
    snapshot_interval,
};
use crate::spellcheck::{
    SpellResult, correction_for_range, evaluate_boundary_autocorrect, is_code_or_config_path,
};

use super::{
    CloseAction, RootView, Stage, Tab, decide_close, open_app_window, open_window_from_paths,
};

/// Longest word autocorrect looks at; anything longer is not prose.
const MAX_CORRECTED_WORD_CHARS: usize = 64;

/// Text handed to one spellcheck pass, from just above the viewport.
const SPELLCHECK_CHARS: usize = 200_000;

const EXTERNAL_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// Delay before retrying a failed background session snapshot.
pub(crate) const SNAPSHOT_RETRY_DELAY: Duration = Duration::from_secs(5);

/// Pure due-check for background session snapshots: fires once either the
/// short idle debounce (`SNAPSHOT_IDLE`) OR the maximum continuous-edit wait
/// (`SNAPSHOT_MAX_IDLE_WAIT`) has elapsed, subject to the large-buffer
/// interval and any retry backoff after a failed save.
pub(crate) fn session_save_is_due(
    now: Instant,
    dirty_at: Option<Instant>,
    first_dirty_at: Option<Instant>,
    saved_at: Option<Instant>,
    retry_after: Option<Instant>,
    unsaved_bytes: usize,
) -> bool {
    let Some(dirty) = dirty_at else {
        return false;
    };
    if retry_after.is_some_and(|r| now < r) {
        return false;
    }
    let idle_ok = now.saturating_duration_since(dirty) >= SNAPSHOT_IDLE;
    let max_wait_ok =
        first_dirty_at.is_some_and(|f| now.saturating_duration_since(f) >= SNAPSHOT_MAX_IDLE_WAIT);
    let interval_ok = saved_at
        .is_none_or(|s| now.saturating_duration_since(s) >= snapshot_interval(unsaved_bytes));
    (idle_ok || max_wait_ok) && interval_ok
}

/// After a reload, wait this many times its duration before the next
/// one, so a large file that keeps growing does not reload nonstop.
const RELOAD_REST_FACTOR: u32 = 4;

impl RootView {
    pub fn after_edit(&mut self, window: &mut Window, cx: &mut Context<Self>, inserted: &str) {
        let settings = self.settings();
        if self.active >= self.tabs.len() {
            return;
        }
        if self.context_menu.as_ref().is_some_and(|m| m.spell_only) {
            self.context_menu = None;
        }
        self.tabs[self.active].rev += 1;
        self.tabs[self.active].refresh_dirty();
        self.mark_session_dirty();
        {
            let tab = &mut self.tabs[self.active];
            let spell_opts = settings.spell_options();
            let file_skipped =
                spell_opts.skip_code_files && is_code_or_config_path(tab.path.as_deref());
            if settings.spellcheck && settings.autocorrect && !file_skipped && !inserted.is_empty()
            {
                let buf = &tab.buffer;
                let cursor = buf.cursor();
                let last_char = inserted.chars().last().unwrap_or(' ');
                let boundary = !last_char.is_alphanumeric() && last_char != '_';
                if boundary && cursor >= 2 {
                    let word_end = cursor - 1;
                    let mut word_start = word_end;
                    while word_start > 0 && word_end - word_start <= MAX_CORRECTED_WORD_CHARS {
                        match buf.char_at(word_start - 1) {
                            Some(c) if c.is_alphanumeric() || c == '_' => word_start -= 1,
                            _ => break,
                        }
                    }
                    if (1..=MAX_CORRECTED_WORD_CHARS).contains(&(word_end - word_start)) {
                        let typed_word = buf.slice_chars((word_start, word_end));
                        let ctx_start = word_start.saturating_sub(48);
                        let preceding_ctx = buf.slice_chars((ctx_start, word_start));
                        let u_start = buf.char_to_utf16(word_start);
                        let u_end = buf.char_to_utf16(word_end);

                        let replacement =
                            evaluate_boundary_autocorrect(&typed_word, &preceding_ctx, &spell_opts)
                                .or_else(|| {
                                    correction_for_range(&tab.spell_infos, u_start, u_end - u_start)
                                })
                                .or_else(|| {
                                    if (spell_opts.ignore_code_tokens
                                        && crate::spellcheck::is_code_token(&typed_word))
                                        || (spell_opts.ignore_all_caps
                                            && crate::spellcheck::is_all_caps_word(&typed_word))
                                    {
                                        return None;
                                    }
                                    let s = crate::ui::lock_shared(&self.shared);
                                    s.spell.as_ref().and_then(|sp| {
                                        sp.check_word_sync(&typed_word, Duration::from_millis(12))
                                    })
                                });

                        if let Some(repl) = replacement
                            && repl != typed_word
                        {
                            // For repeated-word deletion, also trim the single
                            // preceding space so `the the ` collapses to `the `.
                            let mut del_start = word_start;
                            if repl.is_empty()
                                && del_start > 0
                                && buf.char_at(del_start - 1) == Some(' ')
                            {
                                del_start -= 1;
                            }
                            let buf = &mut tab.buffer;
                            buf.correct_word((del_start, word_end), &repl);
                            tab.rev += 1;
                            tab.refresh_dirty();
                        }
                    }
                }
            }
        }
        self.clamp_scroll(Some(window), cx);
        self.reveal_caret(window, cx);
        cx.notify();
    }

    /// Snapshot slot for one tab: clean path-backed tabs restore from
    /// disk on launch, so they need no slot file (and any stale slot
    /// from an earlier session is ignored because the manifest names
    /// none). Everything else keeps its slot.
    pub(super) fn snapshot_file_for_tab(tab: &Tab, index: usize) -> Option<String> {
        if tab.path.is_some() && !tab.has_unsaved_changes() {
            None
        } else {
            Some(format!("tab-{index}.txt"))
        }
    }

    pub fn window_snap(&self, start_index: usize, buffers: &mut Vec<Rope>) -> WindowSnap {
        self.window_snap_excluding(start_index, &[], buffers)
            .unwrap_or(WindowSnap {
                tabs: Vec::new(),
                active: 0,
                sidebar_collapsed: self.sidebar_collapsed,
                bounds: self.bounds_rect,
                maximized: self.maximized,
                zoom: self.zoom,
            })
    }

    fn window_snap_excluding(
        &self,
        start_index: usize,
        exclude_tab_ids: &[u64],
        buffers: &mut Vec<Rope>,
    ) -> Option<WindowSnap> {
        let mut tabs = Vec::new();
        let mut next_active = 0usize;
        let active_id = self.active_tab().map(|t| t.id);
        for tab in &self.tabs {
            if exclude_tab_ids.contains(&tab.id) {
                continue;
            }
            let idx = tabs.len();
            if Some(tab.id) == active_id {
                next_active = idx;
            }
            let snapshot_file = Self::snapshot_file_for_tab(tab, start_index + idx);
            // Placeholder keeps flattened buffer alignment for the
            // slots of later tabs when this tab has no slot file.
            buffers.push(if snapshot_file.is_some() {
                tab.buffer.snapshot()
            } else {
                Rope::new()
            });
            tabs.push(TabSnap {
                path: tab.path.clone(),
                snapshot_file,
                encoding: tab.encoding.label().to_owned(),
                eol: tab.eol.label().to_owned(),
                cursor: tab.buffer.cursor(),
                scroll_line: tab.scroll_line,
            });
        }
        if tabs.is_empty() {
            return None;
        }
        Some(WindowSnap {
            active: next_active.min(tabs.len() - 1),
            tabs,
            sidebar_collapsed: self.sidebar_collapsed,
            bounds: self.bounds_rect,
            maximized: self.maximized,
            zoom: self.zoom,
        })
    }

    pub fn save_session_all(&self, cx: &mut Context<Self>) -> std::io::Result<()> {
        let (manifest, buffers) = self.build_session_snapshot(cx);
        let store = crate::ui::lock_shared(&self.shared).store.clone();
        store.save_session(&manifest, &buffers)
    }

    /// Synchronously persist a new session generation excluding `exclude_self`
    /// (for a closing window) and/or `exclude_tab_ids` (for discarded tabs).
    /// Advances `last_save_generation` under the store lock so any older
    /// in-flight background autosave cannot resurrect the discarded content.
    pub(super) fn save_session_excluding(
        &self,
        exclude_self: bool,
        exclude_tab_ids: &[u64],
        cx: &mut Context<Self>,
    ) -> std::io::Result<()> {
        if !self.settings().remember_session {
            return Ok(());
        }
        let (manifest, buffers) =
            self.build_session_snapshot_excluding(exclude_self, exclude_tab_ids, cx);
        let store = crate::ui::lock_shared(&self.shared).store.clone();
        if manifest.windows.is_empty() {
            store.clear_session()
        } else {
            store.save_session(&manifest, &buffers)
        }
    }

    pub(crate) fn save_session_all_async(&self, cx: &mut Context<Self>) {
        let (manifest, buffers) = self.build_session_snapshot(cx);
        let store = crate::ui::lock_shared(&self.shared).store.clone();
        let generation = store.claim_save_generation();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let res = async_cx
                .background_executor()
                .spawn(
                    async move { store.save_session_generation(generation, &manifest, &buffers) },
                )
                .await;
            match res {
                Ok(()) => {
                    async_cx.update(|cx| {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |v, _cx| {
                                v.session_retry_after = None;
                            });
                        }
                    });
                }
                Err(err) => {
                    async_cx.update(|cx| {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |v, cx| {
                                v.banner = Some(super::Banner::Error(format!(
                                    "Could not back up session: {err}"
                                )));
                                v.session_retry_after = Some(Instant::now() + SNAPSHOT_RETRY_DELAY);
                                v.mark_session_dirty();
                                cx.notify();
                            });
                        }
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn build_session_snapshot(
        &self,
        cx: &mut Context<Self>,
    ) -> (SessionManifest, Vec<Rope>) {
        self.build_session_snapshot_excluding(false, &[], cx)
    }

    fn build_session_snapshot_excluding(
        &self,
        exclude_self: bool,
        exclude_tab_ids: &[u64],
        cx: &mut Context<Self>,
    ) -> (SessionManifest, Vec<Rope>) {
        let mut buffers: Vec<Rope> = Vec::new();
        let mut windows = Vec::new();
        let mut start = 0usize;
        let my_id = cx.entity_id();
        let roots: Vec<_> = {
            let mut s = crate::ui::lock_shared(&self.shared);
            s.roots.retain(|weak| weak.upgrade().is_some());
            s.roots.clone()
        };
        for weak in roots {
            let Some(entity) = weak.upgrade() else {
                continue;
            };
            let snap = if entity.entity_id() == my_id {
                if exclude_self {
                    continue;
                }
                self.window_snap_excluding(start, exclude_tab_ids, &mut buffers)
            } else {
                entity
                    .read(cx)
                    .window_snap_excluding(start, &[], &mut buffers)
            };
            if let Some(snap) = snap {
                start += snap.tabs.len();
                windows.push(snap);
            }
        }
        if windows.is_empty()
            && !exclude_self
            && let Some(snap) = self.window_snap_excluding(0, exclude_tab_ids, &mut buffers)
        {
            windows.push(snap);
        }
        (SessionManifest { windows }, buffers)
    }

    fn tick_polls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_field.update(cx, |f, _cx| f.take_submit()) {
            self.find_step(true, window, cx);
        }
        if self.goto_field.update(cx, |f, _cx| f.take_submit()) {
            self.apply_goto(window, cx);
            if !self.goto_open {
                let fh = self.focus_handle.clone();
                window.focus(&fh, cx);
            }
        }
        if self.stage == Stage::Settings {
            self.maybe_load_fonts(cx);
        }
        if let Some(pending) = self.pending_field_focus.take() {
            let fh = match pending {
                super::PendingFieldFocus::Find => self.find_field.read(cx).focus_handle_clone(),
                super::PendingFieldFocus::Goto => self.goto_field.read(cx).focus_handle_clone(),
            };
            window.focus(&fh, cx);
        }
        if self.is_selecting {
            self.drag_select_autoscroll(window, cx);
        }
        if self.find_open || self.replace_open {
            self.maybe_recompute_find_async(cx);
        }
        self.run_pending_find(window, cx);
        self.maybe_count_words(cx);
        self.poll_clipboard(cx);
    }

    /// Count a large document's words off the UI thread. Edits made
    /// meanwhile are already accounted for (see `buffer::words`).
    fn maybe_count_words(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.word_job.is_some() {
            return;
        }
        let Some(job) = tab.buffer.word_count_job() else {
            return;
        };
        let owner = CancelOnDrop::default();
        let cancel = owner.flag();
        tab.word_job = Some(owner);
        let tab_id = tab.id;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move { job.run(&cancel) })
                .await;
            async_cx.update(|cx| {
                let Some(view) = weak.upgrade() else { return };
                view.update(cx, |v, cx| {
                    let Some(tab) = v.tabs.iter_mut().find(|t| t.id == tab_id) else {
                        return;
                    };
                    tab.word_job = None;
                    if let Some(result) = result {
                        tab.buffer.finish_word_count(result);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    /// Text this window's unsaved tabs would write to the session cache.
    fn unsaved_bytes(&self) -> usize {
        self.tabs
            .iter()
            .filter(|t| t.path.is_none() || t.has_unsaved_changes())
            .map(|t| t.buffer.len_bytes())
            .sum()
    }

    fn session_save_due(&self) -> bool {
        session_save_is_due(
            Instant::now(),
            self.session_dirty_at,
            self.session_first_dirty_at,
            self.session_saved_at,
            self.session_retry_after,
            self.unsaved_bytes(),
        )
    }

    /// Surface a session-save error on another live window and schedule an
    /// autosave retry there (used when a clean window closes despite a failed
    /// session write).
    pub(super) fn report_session_error_to_peer(&self, message: String, cx: &mut Context<Self>) {
        let self_id = cx.entity_id();
        let roots = crate::ui::lock_shared(&self.shared).roots.clone();
        for weak in roots {
            if let Some(other) = weak.upgrade()
                && other.entity_id() != self_id
            {
                other.update(cx, |v, cx| {
                    v.banner = Some(super::Banner::Error(message.clone()));
                    v.session_retry_after = Some(Instant::now() + SNAPSHOT_RETRY_DELAY);
                    v.mark_session_dirty();
                    cx.notify();
                });
                break;
            }
        }
    }

    /// Mark one other live window session-dirty so that closing this
    /// non-last window causes the remaining window to rewrite the manifest
    /// without it.
    pub(super) fn mark_other_window_session_dirty(&self, cx: &mut Context<Self>) {
        let self_id = cx.entity_id();
        let roots = crate::ui::lock_shared(&self.shared).roots.clone();
        for weak in roots {
            if let Some(other) = weak.upgrade()
                && other.entity_id() != self_id
            {
                other.update(cx, |v, _cx| v.mark_session_dirty());
                break;
            }
        }
    }

    fn maybe_load_fonts(&mut self, cx: &mut Context<Self>) {
        let needs = {
            let s = crate::ui::lock_shared(&self.shared);
            s.font_families.is_none() && !s.fonts_loading
        };
        if !needs {
            return;
        }
        {
            let mut s = crate::ui::lock_shared(&self.shared);
            s.fonts_loading = true;
        }
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let families = async_cx
                .background_executor()
                .spawn(async { crate::ui::fonts::installed_families() })
                .await;
            async_cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| {
                        let mut s = crate::ui::lock_shared(&v.shared);
                        s.font_families = Some(families);
                        s.fonts_loading = false;
                        drop(s);
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    }

    pub(crate) fn caret_anchor_now(
        &self,
        window: &Window,
    ) -> (u64, u64, usize, (usize, usize), bool) {
        let Some(tab) = self.active_tab() else {
            return (0, 0, 0, (0, 0), false);
        };
        let focused = self.stage == Stage::Editor
            && self.focus_handle.is_focused(window)
            && window.is_window_active();
        (
            tab.id,
            tab.rev,
            tab.buffer.cursor(),
            tab.buffer.selection(),
            focused,
        )
    }

    fn tick_caret_blink(&mut self, window: &Window, cx: &mut Context<Self>) {
        let anchor = self.caret_anchor_now(window);
        if anchor != self.caret_blink_anchor {
            self.caret_blink_anchor = anchor;
            self.caret_blink_since = Instant::now();
            if !self.caret_visible {
                self.caret_visible = true;
                cx.notify();
            }
        } else if anchor.4 && anchor.3.0 == anchor.3.1 {
            let next = crate::ui::editor::caret_blink_visible(
                self.caret_blink_since.elapsed(),
                self.caret_blink_period,
            );
            if next != self.caret_visible {
                self.caret_visible = next;
                cx.notify();
            }
        } else if !self.caret_visible {
            self.caret_visible = true;
        }

        let period = self.caret_blink_period;
        if self.find_open {
            self.find_field
                .update(cx, |f, cx| f.tick_blink(period, window, cx));
        }
        if self.replace_open {
            self.replace_field
                .update(cx, |f, cx| f.tick_blink(period, window, cx));
        }
        if self.goto_open {
            self.goto_field
                .update(cx, |f, cx| f.tick_blink(period, window, cx));
        }
    }

    pub fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tick_polls(window, cx);
        self.tick_caret_blink(window, cx);
        self.poll_print_task(cx);

        let accent_gen = self
            .accent_generation
            .load(std::sync::atomic::Ordering::Acquire);
        if accent_gen != self.seen_accent_gen {
            self.seen_accent_gen = accent_gen;
            if self.settings().theme_style == crate::theme::ThemeStyle::System {
                let prev = self.palette;
                self.refresh_palette();
                if self.palette != prev {
                    cx.notify();
                }
            }
        }

        let request = {
            let s = crate::ui::lock_shared(&self.shared);
            s.ipc_rx.as_ref().and_then(|rx| rx.try_recv().ok())
        };
        if let Some(req) = request {
            self.apply_ipc(req, window, cx);
        }

        {
            let drained: Vec<SpellResult> = {
                let s = crate::ui::lock_shared(&self.shared);
                match &s.spell {
                    Some(spell) => {
                        let mut v = Vec::new();
                        while let Ok(result) = spell.result_rx.try_recv() {
                            v.push(result);
                        }
                        v
                    }
                    None => Vec::new(),
                }
            };
            if !drained.is_empty() {
                let mut s = crate::ui::lock_shared(&self.shared);
                s.spell_inbox.extend(drained);
            }
        }
        self.claim_spell_results(cx);
        self.maybe_schedule_spellcheck(cx);

        if self.session_save_due() {
            let remember = self.settings().remember_session;
            if remember {
                self.save_session_all_async(cx);
                self.session_saved_at = Some(Instant::now());
            }
            self.session_dirty_at = None;
            self.session_first_dirty_at = None;
        }

        if Instant::now() >= self.next_external_check {
            self.next_external_check = Instant::now() + EXTERNAL_CHECK_INTERVAL;
            self.check_external_changes(cx);
        }
    }

    fn claim_spell_results(&mut self, cx: &mut Context<Self>) {
        let mut s = crate::ui::lock_shared(&self.shared);
        let mut claimed = Vec::new();
        let mut claimed_gen = 0u64;
        let mut suggestions: Option<Vec<String>> = None;
        let mut languages_update: Option<(Vec<String>, Option<String>)> = None;
        s.spell_inbox.retain(|r| match r {
            SpellResult::Check { generation, errors }
                if self.tabs.iter().any(|t| t.spell_gen == *generation) =>
            {
                claimed = errors.clone();
                claimed_gen = *generation;
                false
            }
            SpellResult::Suggestions {
                word,
                suggestions: suggs,
            } if self.pending_suggest_word.as_deref() == Some(word.as_str()) => {
                suggestions = Some(suggs.clone());
                false
            }
            SpellResult::Languages { available, active } => {
                languages_update = Some((available.clone(), active.clone()));
                false
            }
            _ => true,
        });
        let mut initial_lang_to_apply: Option<String> = None;
        if let Some((available, active)) = languages_update {
            let first_init = s.spell_languages.is_empty() && !available.is_empty();
            s.spell_languages = available;
            s.spell_active_language = active;
            if first_init && !s.settings.spell_language.is_empty() {
                initial_lang_to_apply = Some(s.settings.spell_language.clone());
            }
        }
        if let Some(tag) = initial_lang_to_apply
            && let Some(spell) = &s.spell
        {
            spell.set_language(tag);
        }
        drop(s);
        if claimed_gen != 0 {
            if let Some(tab) = self.tabs.iter_mut().find(|t| t.spell_gen == claimed_gen) {
                let base = tab.spell_base_utf16;
                let mut infos = claimed;
                for info in &mut infos {
                    info.start_utf16 += base;
                }
                tab.spell_infos = infos.clone();
                tab.spell_errors = infos
                    .iter()
                    .map(|info| {
                        let buf = &tab.buffer;
                        let s = buf.utf16_to_char(info.start_utf16);
                        let e = buf.utf16_to_char(info.start_utf16 + info.len_utf16);
                        (s, e, info.kind)
                    })
                    .collect();
                tab.spell_rev = tab.rev;
            }
            cx.notify();
        }
        if let Some(suggs) = suggestions {
            if let Some(menu) = &mut self.context_menu {
                menu.suggestions = suggs;
            }
            self.pending_suggest_word = None;
            cx.notify();
        }
    }

    /// Force tabs to re-run spellcheck on the next tick, optionally clearing
    /// visible underlines right away (e.g. when disabling spellcheck).
    pub fn invalidate_spellcheck(&mut self, clear_existing: bool) {
        for tab in &mut self.tabs {
            tab.spell_rev = u64::MAX;
            tab.spell_gen = 0;
            if clear_existing {
                tab.spell_infos.clear();
                tab.spell_errors.clear();
            }
        }
    }

    /// Jump caret and selection to the next flagged spelling/writing issue
    /// in the active tab (wrapping around to the first issue).
    pub fn jump_to_next_spell_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stage != Stage::Editor {
            return;
        }
        let target = self.active_tab().and_then(|tab| {
            if tab.spell_rev != tab.rev || tab.spell_errors.is_empty() {
                return None;
            }
            let cur = tab.buffer.cursor();
            tab.spell_errors
                .iter()
                .find(|&&(s, _, _)| s > cur)
                .or_else(|| tab.spell_errors.first())
                .map(|&(s, e, _)| (s, e))
        });
        if let Some((s, e)) = target {
            if let Some(tab) = self.active_tab_mut() {
                tab.buffer.set_selection(s, e);
            }
            self.reveal_caret(window, cx);
            let fh = self.focus_handle.clone();
            window.focus(&fh, cx);
            cx.notify();
        }
    }

    fn maybe_schedule_spellcheck(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings();
        if !settings.spellcheck {
            if let Some(tab) = self.active_tab_mut()
                && (!tab.spell_errors.is_empty() || !tab.spell_infos.is_empty())
            {
                tab.spell_errors.clear();
                tab.spell_infos.clear();
                tab.spell_rev = tab.rev;
                cx.notify();
            }
            return;
        }
        let spell_opts = settings.spell_options();
        let Some(tab) = self.active_tab() else { return };
        if spell_opts.skip_code_files && is_code_or_config_path(tab.path.as_deref()) {
            if !tab.spell_errors.is_empty() || !tab.spell_infos.is_empty() {
                if let Some(tab) = self.active_tab_mut() {
                    tab.spell_errors.clear();
                    tab.spell_infos.clear();
                    tab.spell_rev = tab.rev;
                }
                cx.notify();
            }
            return;
        }
        if tab.spell_rev == tab.rev {
            return;
        }
        let due = match self.session_dirty_at {
            Some(at) => at.elapsed() >= Duration::from_millis(350),
            None => true,
        };
        if !due {
            return;
        }
        let start_line = tab.scroll_line.saturating_sub(50);
        let start_char = tab.buffer.display_line_range(start_line).0;
        let capped = tab
            .buffer
            .slice_chars((start_char, start_char + SPELLCHECK_CHARS));
        let base_utf16 = tab.buffer.char_to_utf16(start_char);
        let generation = {
            let mut s = crate::ui::lock_shared(&self.shared);
            s.next_spell_gen += 1;
            s.next_spell_gen
        };
        if let Some(tab) = self.active_tab_mut() {
            tab.spell_gen = generation;
            tab.spell_base_utf16 = base_utf16;
            tab.spell_rev = tab.rev;
        }
        {
            let s = crate::ui::lock_shared(&self.shared);
            if let Some(spell) = &s.spell {
                spell.check(generation, capped, spell_opts);
            }
        }
    }

    fn check_external_changes(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        let mut reload_candidate: Option<(u64, PathBuf)> = None;
        for tab in &self.tabs {
            let Some(path) = tab.path.clone() else {
                continue;
            };
            if !file_io::changed_on_disk(&path, tab.disk_modified, tab.disk_len) {
                continue;
            }
            if !tab.dirty {
                if reload_candidate.is_none() && !self.external_reload_in_flight {
                    reload_candidate = Some((tab.id, path));
                }
            } else {
                let already = matches!(&self.banner, Some(super::Banner::ExternalChanged { path: p }) if p == &path);
                if !already {
                    self.banner = Some(super::Banner::ExternalChanged { path });
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
        if let Some((tab_id, path)) = reload_candidate {
            let weak = cx.entity().downgrade();
            let window_handle = self.window_handle;
            self.external_reload_in_flight = true;
            cx.spawn(async move |_w, async_cx| {
                let started = Instant::now();
                let loaded = async_cx
                    .background_executor()
                    .spawn(async move { file_io::load_file(&path) })
                    .await;
                let rest = (started.elapsed() * RELOAD_REST_FACTOR).max(EXTERNAL_CHECK_INTERVAL);
                async_cx.update(|cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |v, cx| {
                            v.external_reload_in_flight = false;
                            v.next_external_check = Instant::now() + rest;
                            v.apply_external_reload(tab_id, loaded, cx);
                        });
                        if let Some(wh) = window_handle {
                            let _ = wh.update(cx, |v, window, cx| v.clamp_scroll(Some(window), cx));
                        }
                    }
                });
            })
            .detach();
        }
    }

    fn apply_external_reload(
        &mut self,
        tab_id: u64,
        loaded: std::io::Result<file_io::LoadedFile>,
        cx: &mut Context<Self>,
    ) {
        let Ok(loaded) = loaded else { return };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.dirty {
            return;
        }
        let loaded = loaded.keeping(tab.saved_encoding);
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
        self.mark_session_dirty();
        cx.notify();
    }

    /// True when this window holds exactly one pristine empty untitled
    /// tab: opening a file in a new window leaves it as pure noise.
    pub(super) fn is_pristine_empty_window(&self) -> bool {
        self.tabs.len() == 1
            && self.tabs[0].path.is_none()
            && self.tabs[0].buffer.is_empty()
            && !self.tabs[0].has_unsaved_changes()
    }

    /// Activate the newest live window, newest first. Handles whose
    /// window is gone fail update(); those dead handles are pruned while
    /// searching. Returns false when no handle is live (caller activates
    /// its own window as the fallback).
    fn activate_latest_live_window(&mut self, cx: &mut Context<Self>) -> bool {
        let handles = {
            let s = crate::ui::lock_shared(&self.shared);
            s.window_handles.clone()
        };
        let mut dead: Vec<usize> = Vec::new();
        let mut activated = false;
        for (idx, handle) in handles.iter().enumerate().rev() {
            if handle
                .update(cx, |_view, window, _cx| {
                    window.activate_window();
                })
                .is_ok()
            {
                activated = true;
                break;
            }
            dead.push(idx);
        }
        if !dead.is_empty() {
            let mut s = crate::ui::lock_shared(&self.shared);
            let mut idx = 0usize;
            s.window_handles.retain(|_| {
                let keep = !dead.contains(&idx);
                idx += 1;
                keep
            });
        }
        activated
    }

    pub fn apply_ipc(&mut self, req: IpcRequest, window: &mut Window, cx: &mut Context<Self>) {
        let mode_new_window = {
            let s = crate::ui::lock_shared(&self.shared);
            s.settings.open_mode == OpenMode::NewWindow
        };
        if req.force_new_window || (mode_new_window && (!req.files.is_empty() || req.activate_only))
        {
            if req.files.is_empty() {
                let spec = Self::fresh_untitled_spec(&self.shared, Some(cx));
                open_app_window(cx, &self.shared, spec);
            } else if self.is_pristine_empty_window() {
                // Reuse this window for the file (closing it instead
                // would quit the app: it is the last window until the
                // file window exists).
                self.load_paths_into_self(req.files, cx);
                window.activate_window();
            } else {
                open_window_from_paths(&self.shared, req.files, cx);
            }
            return;
        }
        if req.files.is_empty() {
            if !self.activate_latest_live_window(cx) {
                window.activate_window();
            }
            return;
        }
        self.open_paths(req.files, false, window, cx);
        // A warm launch with files must surface the window that just
        // received them, not only the activate-only request.
        window.activate_window();
    }

    fn gpui_window_bounds_rect(window: &Window) -> [f32; 4] {
        // window_bounds() is GPUI's round-trip API for reopening a
        // closed window (client bounds derived from the OS window
        // placement). window.bounds() mixes the outer-frame origin
        // with the client size; restoring that as Windowed client
        // bounds shifts the window up by half the non-client height
        // on every launch.
        let b = match window.window_bounds() {
            gpui::WindowBounds::Windowed(b)
            | gpui::WindowBounds::Maximized(b)
            | gpui::WindowBounds::Fullscreen(b) => b,
        };
        [
            f32::from(b.origin.x),
            f32::from(b.origin.y),
            f32::from(b.size.width),
            f32::from(b.size.height),
        ]
    }

    /// Capture live `(bounds_rect, maximized)` from the OS window.
    /// Returns `None` when the window is minimized so the caller
    /// preserves the last non-minimized placement.
    fn capture_window_bounds(window: &Window) -> Option<([f32; 4], bool)> {
        // Fullscreen is not a placement to persist: GetWindowRect reports
        // the monitor rect and IsZoomed is false, while GPUI keeps the
        // pre-fullscreen restore bounds in `window_bounds()`. Return those
        // as windowed instead of saving a screen-sized frame.
        if window.is_fullscreen() {
            return Some((Self::gpui_window_bounds_rect(window), false));
        }
        #[cfg(windows)]
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use windows::Win32::Foundation::{HWND, RECT};
            use windows::Win32::UI::WindowsAndMessaging::{
                GetClientRect, GetWindowRect, IsIconic, IsZoomed,
            };

            if let Ok(handle) = HasWindowHandle::window_handle(window)
                && let RawWindowHandle::Win32(win32) = handle.as_raw()
            {
                let hwnd = HWND(win32.hwnd.get() as *mut std::ffi::c_void);
                // SAFETY: `hwnd` is the live Win32 window handle borrowed
                // from `window` for the duration of this call; the queried
                // Win32 APIs only read window state/geometry into stack PODs.
                unsafe {
                    if IsIconic(hwnd).as_bool() {
                        return None;
                    }
                    if IsZoomed(hwnd).as_bool() {
                        return Some((Self::gpui_window_bounds_rect(window), true));
                    }
                    let mut wr = RECT::default();
                    let mut cr = RECT::default();
                    // Reading GetWindowRect instead of GetWindowPlacement().rcNormalPosition
                    // captures Windows Aero Snap (Win+Left/Right, Snap Layouts, edge-drag)
                    // and external window-manager moves that leave rcNormalPosition stale.
                    if GetWindowRect(hwnd, &mut wr).is_ok()
                        && GetClientRect(hwnd, &mut cr).is_ok()
                        && let Some(rect) = logical_client_bounds(
                            (wr.left, wr.top, wr.right - wr.left, wr.bottom - wr.top),
                            (cr.right - cr.left, cr.bottom - cr.top),
                            window.scale_factor(),
                        )
                    {
                        return Some((rect, false));
                    }
                }
            }
        }
        Some((Self::gpui_window_bounds_rect(window), window.is_maximized()))
    }

    /// Populate or refresh bounds from the live window without marking
    /// the session dirty (used on initial open and immediately before
    /// closing).
    pub(super) fn seed_bounds_from_window(&mut self, window: &Window) {
        if let Some((rect, maximized)) = Self::capture_window_bounds(window) {
            self.bounds_rect = Some(rect);
            self.maximized = maximized;
        }
    }

    pub fn on_bounds(&mut self, window: &Window, _cx: &mut Context<Self>) {
        if let Some((rect, maximized)) = Self::capture_window_bounds(window) {
            self.bounds_rect = Some(rect);
            self.maximized = maximized;
            self.mark_session_dirty();
        }
    }

    pub fn on_should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.force_close {
            return true;
        }
        self.seed_bounds_from_window(window);
        let remember_session = self.settings().remember_session;
        let has_unsaved = self.tabs.iter().any(|t| t.has_unsaved_changes());
        match decide_close(cx.windows().len(), remember_session, has_unsaved) {
            CloseAction::CloseAndSaveSession => match self.save_session_all(cx) {
                Ok(()) => true,
                Err(e) if has_unsaved => {
                    // The cache is the only copy of this work, so ask.
                    self.banner = Some(super::Banner::Error(format!(
                        "Could not save the session: {e}"
                    )));
                    self.begin_window_close(cx);
                    false
                }
                Err(e) => {
                    eprintln!("scintilla-notepad: session not saved on close: {e}");
                    true
                }
            },
            CloseAction::CloseAndClearSession => {
                let s = crate::ui::lock_shared(&self.shared);
                let _ = s.store.clear_session();
                true
            }
            CloseAction::CloseWithoutSessionWrite => {
                if let Err(e) = self.save_session_excluding(true, &[], cx) {
                    // Clean non-last window: nothing is being discarded, so
                    // close anyway, surface the error on a surviving window,
                    // and retry the session write from there.
                    self.report_session_error_to_peer(format!("Could not update session: {e}"), cx);
                }
                self.session_dirty_at = None;
                self.session_first_dirty_at = None;
                true
            }
            CloseAction::PromptSave => {
                self.begin_window_close(cx);
                false
            }
        }
    }
}

/// Translate live outer-window and client physical rects into logical
/// `[x, y, w, h]` client bounds. Mirrors GPUI's split-half frame offsets
/// (`calculate_client_rect`), so a windowed placement round-trips through
/// `WindowBounds::Windowed`. Returns `None` for an empty client area.
#[cfg(windows)]
pub(super) fn logical_client_bounds(
    outer: (i32, i32, i32, i32),
    client: (i32, i32),
    scale: f32,
) -> Option<[f32; 4]> {
    let (left, top, outer_w, outer_h) = outer;
    let (client_w, client_h) = client;
    if client_w <= 0 || client_h <= 0 {
        return None;
    }
    let left_offset = (outer_w - client_w) / 2;
    let top_offset = (outer_h - client_h) / 2;
    let scale = scale.max(0.1);
    Some([
        (left + left_offset) as f32 / scale,
        (top + top_offset) as f32 / scale,
        client_w as f32 / scale,
        client_h as f32 / scale,
    ])
}
