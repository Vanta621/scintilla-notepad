//! Tab lifecycle and file open/save operations for `RootView`.

use std::path::{Path, PathBuf};

use gpui::{Context, Window};

use crate::file_io;
use crate::session::OpenMode;

use super::{
    Banner, RootView, SaveConflict, SaveJob, SaveOutcome, SaveRequest, Stage, Tab, TabInit,
    open_app_window_with_tab, open_window_from_paths,
};

/// Closed tabs kept for Ctrl+Shift+T, and how much text they may hold.
/// The newest is always kept, whatever its size.
const MAX_CLOSED_TABS: usize = 10;
const MAX_CLOSED_BYTES: usize = 256 * 1024 * 1024;

fn trim_closed_tabs(closed: &mut Vec<TabInit>) {
    let mut bytes = 0usize;
    let mut keep = 0usize;
    for tab in closed.iter().rev().take(MAX_CLOSED_TABS) {
        bytes += tab.text.len_bytes();
        if keep > 0 && bytes > MAX_CLOSED_BYTES {
            break;
        }
        keep += 1;
    }
    closed.drain(..closed.len() - keep);
}

/// The system Save As dialog. Blocks until answered.
pub(super) fn system_save_dialog(name: &str) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Save As")
        .set_file_name(name)
        .add_filter("Text files", &["txt", "md", "rs", "log", "json", "toml"])
        .add_filter("All files", &["*"])
        .save_file()
}

/// Fixed vertical stride (62px row + 4px gap) of a sidebar tab item.
pub(crate) const SIDEBAR_TAB_STRIDE: f32 = 66.0;

impl RootView {
    pub fn new_tab(&mut self, cx: &mut Context<Self>) {
        self.sidebar_close_pad = 0.0;
        self.tabs_scroll_target = None;
        let tab = Self::make_untitled_tab(&self.shared);
        self.tabs.push(tab);
        self.stage = Stage::Editor;
        self.set_active_tab(self.tabs.len() - 1, cx);
    }

    pub(super) fn snapshot_tab(tab: &super::Tab) -> TabInit {
        let text = tab.buffer.snapshot();
        TabInit {
            path: tab.path.clone(),
            saved_text: text.clone(),
            text,
            encoding: tab.encoding,
            eol: tab.eol,
            saved_encoding: tab.saved_encoding,
            saved_eol: tab.saved_eol,
            cursor: tab.buffer.cursor(),
            scroll_line: tab.scroll_line,
            disk_modified: tab.disk_modified,
            disk_len: tab.disk_len,
        }
    }

    /// Reopen the most recently closed tab (Ctrl+Shift+T).
    pub fn reopen_closed_tab(&mut self, cx: &mut Context<Self>) {
        let Some(init) = self.closed_tabs.pop() else {
            return;
        };
        let id = {
            let mut s = crate::ui::lock_shared(&self.shared);
            let id = s.next_tab_id;
            s.next_tab_id += 1;
            id
        };
        self.sidebar_close_pad = 0.0;
        self.tabs_scroll_target = None;
        let tab = Self::build_tab(id, init);
        self.tabs.push(tab);
        self.stage = Stage::Editor;
        self.set_active_tab(self.tabs.len() - 1, cx);
    }

    /// Remove a tab unconditionally and push a snapshot to `closed_tabs`.
    /// Returns `true` when that removed the window's last tab (caller must
    /// close the window instead of spawning a blank tab).
    pub(super) fn force_close_tab(&mut self, id: u64) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
            return self.tabs.is_empty();
        };
        self.context_menu = None;
        self.tab_menu = None;
        let active_id = self.active_tab().map(|t| t.id);
        let snap = Self::snapshot_tab(&self.tabs[pos]);
        self.closed_tabs.push(snap);
        trim_closed_tabs(&mut self.closed_tabs);
        let was_multi = self.tabs.len() > 1;
        let in_sidebar = !self.settings().top_tab_bar;
        self.tabs.remove(pos);
        if self.tabs.is_empty() {
            self.active = 0;
            return true;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if pos < self.active {
            self.active -= 1;
        }
        if in_sidebar && was_multi {
            // Preserve the sidebar's scrollable height while closing tabs so
            // `offset.y` never clamps upward and shifts the tab above into
            // the stationary cursor.
            self.sidebar_close_pad += SIDEBAR_TAB_STRIDE;
            self.tabs_scroll_target = None;
        } else if self.active_tab().map(|t| t.id) != active_id {
            // The index can stay put while the tab behind it changes (closing
            // a tab left of the active one), so compare identity, not index.
            self.scroll_active_tab_into_view();
        }
        false
    }

    /// Whether `tab_id` can safely be moved out of this window right now.
    /// Blocks transfer while a save modal, save conflict, or active save job
    /// could otherwise deliver its outcome back to this window for a moved tab.
    pub(crate) fn can_transfer_tab(&self, tab_id: u64) -> bool {
        if self.pending_confirm.is_some() || self.save_in_flight {
            return false;
        }
        if self
            .pending_save_conflict
            .as_ref()
            .is_some_and(|c| c.tab_id == tab_id)
        {
            return false;
        }
        if self.save_queue.iter().any(|r| r.tab_id == tab_id) {
            return false;
        }
        self.tabs.iter().any(|t| t.id == tab_id)
    }

    /// Zero-copy extraction of a live `Tab` for cross-window transfer or
    /// detach. Preserves `EditorBuffer` (rope, undo stack, cursor, selection),
    /// dirty state, and scroll position without touching disk or cloning text.
    pub(crate) fn take_tab_for_transfer(&mut self, tab_id: u64) -> Option<Tab> {
        if !self.can_transfer_tab(tab_id) {
            return None;
        }
        let pos = self.tabs.iter().position(|t| t.id == tab_id)?;
        let active_id = self.active_tab().map(|t| t.id);
        let mut tab = self.tabs.remove(pos);
        // Cancel any window-scoped background word count and invalidate
        // window-specific find/spell caches so the destination window
        // recomputes them cleanly on its next tick.
        tab.word_job = None;
        tab.find_matches.clear();
        tab.find_current = None;
        tab.find_rev = u64::MAX;
        tab.spell_rev = u64::MAX;

        if let Some(Banner::ExternalChanged { path }) = &self.banner
            && tab.path.as_deref() == Some(path.as_path())
        {
            self.banner = None;
        }
        self.context_menu = None;
        self.tab_menu = None;
        self.sidebar_close_pad = 0.0;
        self.tabs_scroll_target = None;

        if self.tabs.is_empty() {
            self.active = 0;
        } else if Some(tab_id) == active_id {
            self.active = pos.min(self.tabs.len() - 1);
        } else if let Some(aid) = active_id
            && let Some(new_pos) = self.tabs.iter().position(|t| t.id == aid)
        {
            self.active = new_pos;
        } else {
            self.active = self.active.min(self.tabs.len() - 1);
        }
        self.mark_session_dirty();
        Some(tab)
    }

    /// Accept a `Tab` moved from another window and activate it.
    pub(crate) fn accept_transferred_tab(
        &mut self,
        tab: Tab,
        insert_at: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let idx = insert_at.map_or(self.tabs.len(), |i| i.min(self.tabs.len()));
        self.tabs.insert(idx, tab);
        self.context_menu = None;
        self.tab_menu = None;
        self.sidebar_close_pad = 0.0;
        self.tabs_scroll_target = None;
        self.stage = Stage::Editor;
        self.set_active_tab(idx, cx);
        self.mark_session_dirty();
        cx.notify();
    }

    /// Detach `tab_id` from this window into a brand-new Scintilla window
    /// placed near `drop_screen_logical` (logical screen coordinates).
    /// No-op when this window only holds one tab or the tab cannot transfer.
    pub(crate) fn detach_tab_to_new_window(
        &mut self,
        tab_id: u64,
        drop_screen_logical: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.len() <= 1 {
            return false;
        }
        let Some(tab) = self.take_tab_for_transfer(tab_id) else {
            return false;
        };
        let (w, h) = self
            .bounds_rect
            .map(|r| (r[2].max(400.0), r[3].max(360.0)))
            .unwrap_or((1024.0, 700.0));
        let bounds = drop_screen_logical
            .map(|(x, y)| gpui::Bounds {
                // Do not clamp to >= 0: secondary monitors left/above primary
                // legitimately have negative screen coordinates on Windows.
                origin: gpui::point(gpui::px(x - 80.0), gpui::px(y - 20.0)),
                size: gpui::size(gpui::px(w), gpui::px(h)),
            })
            .or_else(|| {
                self.bounds_rect.map(|r| gpui::Bounds {
                    origin: gpui::point(gpui::px(r[0] + 32.0), gpui::px(r[1] + 32.0)),
                    size: gpui::size(gpui::px(w), gpui::px(h)),
                })
            });
        let shared = self.shared.clone();
        let zoom = self.zoom;
        let sidebar_collapsed = self.sidebar_collapsed;
        cx.defer(move |cx| {
            open_app_window_with_tab(cx, &shared, tab, zoom, sidebar_collapsed, bounds);
        });
        cx.notify();
        true
    }

    /// Move `tab_id` from this window into `target_view`. If this window held
    /// only that single tab, it closes silently without wiping the session.
    pub(crate) fn transfer_tab_to_target(
        &mut self,
        tab_id: u64,
        target_view: gpui::Entity<RootView>,
        insert_at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if target_view.entity_id() == cx.entity_id() {
            return false;
        }
        if target_view.read(cx).pending_confirm.is_some() {
            return false;
        }
        let Some(tab) = self.take_tab_for_transfer(tab_id) else {
            return false;
        };
        let target_window = target_view.update(cx, |target, cx| {
            target.accept_transferred_tab(tab, insert_at, cx);
            target.window_handle
        });
        if let Some(handle) = target_window {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_v, win, _cx| {
                    win.activate_window();
                });
            });
        }
        if self.tabs.is_empty() {
            self.session_dirty_at = None;
            self.force_close = true;
            window.remove_window();
        } else {
            cx.notify();
        }
        true
    }

    pub(super) fn tab_init_from_loaded(path: PathBuf, loaded: file_io::LoadedFile) -> TabInit {
        TabInit {
            path: Some(path),
            saved_text: loaded.text.clone(),
            text: loaded.text,
            encoding: loaded.encoding,
            eol: loaded.eol,
            saved_encoding: loaded.encoding,
            saved_eol: loaded.eol,
            cursor: 0,
            scroll_line: 0,
            disk_modified: loaded.modified,
            disk_len: loaded.len,
        }
    }

    fn canonical(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    pub fn open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        force_new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode_new_window = {
            let s = crate::ui::lock_shared(&self.shared);
            s.settings.open_mode == OpenMode::NewWindow
        };
        if force_new_window || mode_new_window {
            if !paths.is_empty() {
                if self.is_pristine_empty_window() {
                    // Reuse this window for the file instead of leaving
                    // a blank window behind; apply_opened_paths drops
                    // the pristine tab when the file lands.
                    self.load_paths_into_self(paths, cx);
                } else {
                    open_window_from_paths(&self.shared, paths, cx);
                }
            }
            return;
        }
        let _ = window;
        if paths.is_empty() {
            return;
        }
        self.load_paths_into_self(paths, cx);
    }

    /// External paths (drag & drop). Ignored while a save-confirm modal
    /// owns the decision, so a drop cannot mutate tabs behind it.
    /// Returns whether the drop was accepted.
    pub(crate) fn handle_external_paths(
        &mut self,
        files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if files.is_empty() || self.pending_confirm.is_some() {
            return false;
        }
        self.open_paths(files, false, window, cx);
        true
    }

    /// Drop a recent entry whose file no longer exists, persisting the
    /// shortened list.
    fn prune_recent(&mut self, path: &Path, cx: &mut Context<Self>) {
        let (removed, store, recent) = {
            let mut s = crate::ui::lock_shared(&self.shared);
            let before = s.recent.files.len();
            s.recent.files.retain(|p| p != path);
            (
                s.recent.files.len() != before,
                s.store.clone(),
                s.recent.clone(),
            )
        };
        if !removed {
            return;
        }
        let generation = store.claim_recent_generation();
        cx.background_executor()
            .spawn(async move {
                let _ = store.save_recent_generation(generation, &recent);
            })
            .detach();
    }

    /// A fresh open error replaces an older error banner but never an
    /// external-change notice (and never the save-conflict prompt, which
    /// is a separate field).
    fn report_open_error(&mut self, message: String) {
        match &self.banner {
            None | Some(Banner::Error(_)) => self.banner = Some(Banner::Error(message)),
            Some(Banner::ExternalChanged { .. }) => {}
        }
    }

    pub(super) fn load_paths_into_self(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let results = async_cx
                .background_executor()
                .spawn(async move {
                    paths
                        .iter()
                        .map(|p| (p.clone(), file_io::load_file(p)))
                        .collect::<Vec<_>>()
                })
                .await;
            async_cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| v.apply_opened_paths(results, cx));
                }
            });
        })
        .detach();
    }

    fn apply_opened_paths(
        &mut self,
        results: Vec<(PathBuf, Result<file_io::LoadedFile, std::io::Error>)>,
        cx: &mut Context<Self>,
    ) {
        let mut errors: Vec<String> = Vec::new();
        // A file actually landing makes pristine empty untitled tabs
        // redundant; drop them instead of leaving blank tabs behind.
        if results.iter().any(|(_, result)| result.is_ok()) {
            self.tabs.retain(|tab| {
                !(tab.path.is_none() && tab.buffer.is_empty() && !tab.has_unsaved_changes())
            });
        }
        for (path, result) in results {
            let canon = Self::canonical(&path);
            if let Some(idx) = self.tabs.iter().position(|t| {
                t.path
                    .as_deref()
                    .is_some_and(|p| Self::canonical(p) == canon)
            }) {
                self.set_active_tab(idx, cx);
                continue;
            }
            match result {
                Ok(loaded) => {
                    let init = Self::tab_init_from_loaded(path.clone(), loaded);
                    let id = {
                        let mut s = crate::ui::lock_shared(&self.shared);
                        let id = s.next_tab_id;
                        s.next_tab_id += 1;
                        id
                    };
                    self.sidebar_close_pad = 0.0;
                    self.tabs_scroll_target = None;
                    let tab = Self::build_tab(id, init);
                    self.tabs.push(tab);
                    self.set_active_tab(self.tabs.len() - 1, cx);
                    self.add_recent(cx, &path);
                }
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        self.prune_recent(&path, cx);
                    }
                    errors.push(format!("Could not open {}: {e}", path.display()));
                }
            }
        }
        if let Some((first, rest)) = errors.split_first() {
            let message = if rest.is_empty() {
                first.clone()
            } else {
                format!("{first} (+{} more)", rest.len())
            };
            self.report_open_error(message);
        }
        self.stage = Stage::Editor;
        self.mark_session_dirty();
        cx.notify();
    }

    pub fn begin_save_tabs(&mut self, jobs: Vec<(u64, bool)>, cx: &mut Context<Self>) {
        self.start_batch_if_idle();
        self.save_queue
            .extend(jobs.into_iter().map(|(tab_id, force_dialog)| SaveRequest {
                tab_id,
                force_dialog,
                closing: false,
            }));
        self.pump_save_queue(cx);
    }

    /// Failures are summarised per batch: a new one starts with none.
    pub(super) fn start_batch_if_idle(&mut self) {
        if self.save_queue.is_empty()
            && !self.save_in_flight
            && self.pending_save_conflict.is_none()
            && self.close_walk.is_none()
        {
            self.save_batch_errors.clear();
        }
    }

    /// Show the first failure of the batch and how many followed.
    pub(super) fn report_save_failure(&mut self, message: String) {
        self.save_batch_errors.push(message);
        let summary = match self.save_batch_errors.as_slice() {
            [first, rest @ ..] if !rest.is_empty() => format!("{first} (+{} more)", rest.len()),
            all => all.concat(),
        };
        self.banner = Some(Banner::Error(summary));
    }

    pub(crate) fn pump_save_queue(&mut self, cx: &mut Context<Self>) {
        if self.save_in_flight {
            return;
        }
        while let Some(request) = self.save_queue.front().copied() {
            let SaveRequest {
                tab_id,
                force_dialog,
                closing,
            } = request;
            let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
                self.save_queue.pop_front();
                if closing {
                    self.ask_about_next(None, cx);
                }
                continue;
            };
            if !self.tabs[idx].dirty && !force_dialog {
                self.save_queue.pop_front();
                if closing {
                    self.close_walk_saved(tab_id, cx);
                }
                continue;
            }
            let existing_path = self.tabs[idx].path.clone();
            // A1: a plain save must never silently clobber a file that
            // changed on disk since this tab last loaded or saved it.
            // Pause the queue and let the user decide; the job stays at
            // the front so Overwrite/Save As can resume it in place.
            if save_needs_conflict_check(
                existing_path.as_deref(),
                force_dialog,
                self.save_conflict_confirmed,
                tab_id,
            ) && let Some(existing) = existing_path.as_deref()
                && file_io::changed_on_disk(
                    existing,
                    self.tabs[idx].disk_modified,
                    self.tabs[idx].disk_len,
                )
            {
                self.show_tab(idx, cx);
                self.pending_save_conflict = Some(SaveConflict {
                    tab_id,
                    path: existing.to_path_buf(),
                });
                cx.notify();
                return;
            }
            self.save_conflict_confirmed = None;
            let path = match existing_path.filter(|_| !force_dialog) {
                Some(path) => path,
                None => {
                    // The dialog blocks the window, so the tab it is about
                    // has to be on screen first.
                    if self.show_tab(idx, cx) {
                        self.save_waits_for_paint = true;
                        return;
                    }
                    let name = self.tabs[idx].save_dialog_filename();
                    let Some(file) = (self.save_dialog)(&name) else {
                        // Declined: only this tab, and quietly.
                        self.save_queue.pop_front();
                        if closing {
                            self.close_walk_skip(tab_id, cx);
                        }
                        continue;
                    };
                    file
                }
            };
            let job = Self::save_job_for(&self.tabs[idx], path);
            self.save_queue.pop_front();
            self.save_in_flight = true;
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_w, async_cx| {
                let outcome = async_cx
                    .background_executor()
                    .spawn(async move { Self::run_save_job(job) })
                    .await;
                async_cx.update(|cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |v, cx| v.apply_save_result(outcome, closing, cx));
                    }
                });
            })
            .detach();
            return;
        }
    }

    /// Make a tab visible for a question about it. Returns whether that
    /// changed what is on screen.
    pub(super) fn show_tab(&mut self, idx: usize, cx: &mut Context<Self>) -> bool {
        if self.stage == Stage::Editor && self.active == idx {
            return false;
        }
        self.stage = Stage::Editor;
        self.set_active_tab(idx, cx);
        true
    }

    /// Snapshot a queued save. The tab's own encoding and line ending are
    /// what gets written: the encoding menu is the user's choice, never
    /// re-detected from the file being replaced.
    pub(super) fn save_job_for(tab: &Tab, path: PathBuf) -> SaveJob {
        SaveJob {
            tab_id: tab.id,
            path,
            text: tab.buffer.snapshot(),
            version: tab.buffer.version(),
            encoding: tab.encoding,
            eol: tab.eol,
        }
    }

    pub(super) fn run_save_job(job: SaveJob) -> SaveOutcome {
        let result = file_io::save_file_atomic(&job.path, &job.text, job.encoding, job.eol)
            .map_err(|e| e.to_string());
        SaveOutcome {
            tab_id: job.tab_id,
            path: job.path,
            version: job.version,
            encoding: job.encoding,
            eol: job.eol,
            result,
        }
    }

    fn apply_save_result(&mut self, outcome: SaveOutcome, closing: bool, cx: &mut Context<Self>) {
        self.save_in_flight = false;
        match &outcome.result {
            Ok((modified, len)) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == outcome.tab_id) {
                    tab.path = Some(outcome.path.clone());
                    // What reached the disk is the job's snapshot: edits
                    // made while it was being written are still unsaved.
                    tab.saved_version = outcome.version;
                    tab.saved_encoding = outcome.encoding;
                    tab.saved_eol = outcome.eol;
                    tab.disk_modified = *modified;
                    tab.disk_len = *len;
                    tab.refresh_dirty();
                }
                self.add_recent(cx, &outcome.path);
                self.mark_session_dirty();
                if closing {
                    self.close_walk_saved(outcome.tab_id, cx);
                }
            }
            Err(e) => {
                self.report_save_failure(format!("Could not save {}: {e}", outcome.path.display()));
                if closing {
                    self.close_walk_skip(outcome.tab_id, cx);
                }
            }
        }
        self.pump_save_queue(cx);
        cx.notify();
    }

    /// The passive external-change notice is superseded once the user
    /// answered the save-time prompt for that file.
    fn dismiss_external_banner_for(&mut self, path: &Path) {
        if matches!(&self.banner, Some(Banner::ExternalChanged { path: p }) if p == path) {
            self.banner = None;
        }
    }

    /// Overwrite: accept the current disk state as the new baseline and
    /// let the queued save proceed atomically.
    pub(crate) fn resolve_save_conflict_overwrite(&mut self, cx: &mut Context<Self>) {
        let Some(conflict) = self.pending_save_conflict.take() else {
            return;
        };
        self.dismiss_external_banner_for(&conflict.path);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == conflict.tab_id)
            && let Ok(meta) = std::fs::metadata(&conflict.path)
        {
            tab.disk_modified = meta.modified().ok();
            tab.disk_len = meta.len();
        }
        self.save_conflict_confirmed = Some(conflict.tab_id);
        self.pump_save_queue(cx);
        cx.notify();
    }

    /// Reload: replace the tab with the disk content, then resume the
    /// queue once the load lands (`reload_tab_from_disk`).
    pub(crate) fn resolve_save_conflict_reload(&mut self, cx: &mut Context<Self>) {
        let Some(conflict) = self.pending_save_conflict.take() else {
            return;
        };
        self.reload_for = self
            .save_queue
            .pop_front_if(|r| r.tab_id == conflict.tab_id);
        self.reload_tab_from_disk(&conflict.path, cx);
    }

    /// The reload a conflict prompt asked for has finished. A close that
    /// was waiting on the save takes the reloaded tab as saved.
    pub(crate) fn after_conflict_reload(
        &mut self,
        request: SaveRequest,
        failure: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match failure {
            None if request.closing => self.close_walk_saved(request.tab_id, cx),
            None => {}
            Some(message) => {
                self.report_save_failure(message);
                if request.closing {
                    self.close_walk_skip(request.tab_id, cx);
                }
            }
        }
        self.pump_save_queue(cx);
    }

    /// Save As: reopen the same save with the dialog so it lands on a
    /// path the user picks explicitly.
    pub(crate) fn resolve_save_conflict_save_as(&mut self, cx: &mut Context<Self>) {
        let Some(conflict) = self.pending_save_conflict.take() else {
            return;
        };
        self.dismiss_external_banner_for(&conflict.path);
        if let Some(request) = self
            .save_queue
            .front_mut()
            .filter(|r| r.tab_id == conflict.tab_id)
        {
            request.force_dialog = true;
        }
        self.pump_save_queue(cx);
        cx.notify();
    }

    /// Cancel: this tab is not saved, quietly, and the queue carries on.
    pub(crate) fn cancel_save_conflict(&mut self, cx: &mut Context<Self>) {
        let Some(conflict) = self.pending_save_conflict.take() else {
            return;
        };
        let request = self
            .save_queue
            .pop_front_if(|r| r.tab_id == conflict.tab_id);
        if request.is_some_and(|r| r.closing) {
            self.close_walk_skip(conflict.tab_id, cx);
        }
        self.pump_save_queue(cx);
        cx.notify();
    }

    pub fn save_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.begin_save_tabs(vec![(id, false)], cx);
    }

    pub fn save_as_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.begin_save_tabs(vec![(id, true)], cx);
    }

    pub fn save_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let jobs: Vec<(u64, bool)> = self
            .tabs
            .iter()
            .filter(|t| t.dirty)
            .map(|t| (t.id, false))
            .collect();
        self.begin_save_tabs(jobs, cx);
    }
}

/// Whether a queued save must first ask about an on-disk change: only a
/// plain save (no Save As dialog) to an existing path, and only once per
/// tab (an Overwrite answer records the tab id).
pub(super) fn save_needs_conflict_check(
    existing_path: Option<&Path>,
    force_dialog: bool,
    confirmed_tab: Option<u64>,
    tab_id: u64,
) -> bool {
    existing_path.is_some() && !force_dialog && confirmed_tab != Some(tab_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_io::{Encoding, LineEnding};
    use ropey::Rope;

    fn closed(text: Rope) -> TabInit {
        TabInit {
            path: None,
            saved_text: text.clone(),
            text,
            encoding: Encoding::Utf8,
            eol: LineEnding::Lf,
            saved_encoding: Encoding::Utf8,
            saved_eol: LineEnding::Lf,
            cursor: 0,
            scroll_line: 0,
            disk_modified: None,
            disk_len: 0,
        }
    }

    #[test]
    fn closed_tabs_are_bounded_by_count_and_text_but_keep_the_newest() {
        let mut tabs: Vec<TabInit> = (0..12).map(|_| closed(Rope::from("x"))).collect();
        trim_closed_tabs(&mut tabs);
        assert_eq!(tabs.len(), MAX_CLOSED_TABS);

        // Doubling shares nodes, so the oversized rope is cheap to build.
        let mut huge = Rope::from("0123456789abcdef".repeat(1024));
        while huge.len_bytes() <= MAX_CLOSED_BYTES {
            huge.append(huge.clone());
        }
        tabs.push(closed(huge));
        trim_closed_tabs(&mut tabs);
        assert_eq!(tabs.len(), 1, "the huge tab displaces the older ones");
        tabs.push(closed(Rope::from("small")));
        trim_closed_tabs(&mut tabs);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].text, "small");
        trim_closed_tabs(&mut Vec::new());
    }
}
