//! Tab lifecycle and file open/save operations for `RootView`.

use std::path::{Path, PathBuf};

use gpui::{Context, Window};

use crate::file_io;
use crate::session::OpenMode;

use super::{
    Banner, RootView, SaveCompletion, SaveConflict, SaveJob, SaveOutcome, Stage, Tab, TabInit,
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
    fn force_close_tab(&mut self, id: u64) -> bool {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
            return self.tabs.is_empty();
        };
        self.context_menu = None;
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

    /// Close this window after its last clean/saved tab was explicitly closed
    /// (Windows 11 Notepad behaviour). Synchronously persists a new session
    /// generation excluding this window (or clears the session when it is the
    /// last window); on write failure, closes anyway since nothing unsaved is
    /// being discarded and hands the error + retry to a surviving window.
    fn close_window_after_last_tab(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Err(e) = self.save_session_excluding(true, &[], cx) {
            self.report_session_error_to_peer(format!("Could not update session: {e}"), cx);
        }
        if !self.settings().remember_session && cx.windows().len() <= 1 {
            let store = crate::ui::lock_shared(&self.shared).store.clone();
            let _ = store.clear_session();
        }
        self.session_dirty_at = None;
        self.session_first_dirty_at = None;
        self.force_close = true;
        if let Some(w) = window {
            w.remove_window();
        } else if let Some(handle) = self.window_handle {
            let _ = handle.update(cx, |_view, w, _cx| {
                w.remove_window();
            });
        }
    }

    pub fn close_tab_by_id(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_confirm.is_some() {
            return;
        }
        let dirty = self
            .tabs
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.has_unsaved_changes())
            .unwrap_or(false);
        if dirty {
            self.prompt_close_tabs(vec![id], window, cx);
            return;
        }
        let empties_window = self.tabs.len() <= 1;
        let save_err = self.save_session_excluding(empties_window, &[id], cx).err();
        if self.force_close_tab(id) {
            if let Some(e) = save_err {
                self.report_session_error_to_peer(format!("Could not update session: {e}"), cx);
            }
            if !self.settings().remember_session && cx.windows().len() <= 1 {
                let store = crate::ui::lock_shared(&self.shared).store.clone();
                let _ = store.clear_session();
            }
            self.session_dirty_at = None;
            self.session_first_dirty_at = None;
            self.force_close = true;
            window.remove_window();
        } else if let Some(e) = save_err {
            // Clean tab closed despite failed session write: show the error
            // and retry autosave on the remaining tabs.
            self.banner = Some(Banner::Error(format!("Could not update session: {e}")));
            self.session_retry_after =
                Some(std::time::Instant::now() + super::session_tick::SNAPSHOT_RETRY_DELAY);
            self.mark_session_dirty();
            cx.notify();
        } else {
            self.session_dirty_at = None;
            self.session_first_dirty_at = None;
            cx.notify();
        }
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
        if self.save_queue.iter().any(|(id, _)| *id == tab_id) {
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

    fn prompt_close_tabs(&mut self, ids: Vec<u64>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_confirm(SaveCompletion::CloseTabs(ids), window, cx);
    }

    pub(super) fn open_confirm(
        &mut self,
        completion: SaveCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_confirm.is_some() {
            return;
        }
        self.open_menu = None;
        self.recent_sub_open = false;
        self.context_menu = None;
        self.pending_confirm = Some(completion);
        let fh = self.confirm_focus.clone();
        window.focus(&fh, cx);
        cx.notify();
    }

    pub fn confirm_save(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_confirm.take() else {
            return;
        };
        cx.stop_propagation();
        let jobs: Vec<(u64, bool)> = match &pending {
            SaveCompletion::CloseTabs(ids) => ids.iter().map(|id| (*id, false)).collect(),
            SaveCompletion::CloseWindow => self
                .tabs
                .iter()
                .filter(|t| t.has_unsaved_changes())
                .map(|t| (t.id, false))
                .collect(),
        };
        self.begin_save_tabs(jobs, Some(pending), cx);
    }

    pub fn confirm_dont_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_confirm.take() else {
            return;
        };
        cx.stop_propagation();
        match pending {
            SaveCompletion::CloseTabs(ids) => {
                let empties_window = self.tabs.iter().all(|t| ids.contains(&t.id));
                if let Err(e) = self.save_session_excluding(empties_window, &ids, cx) {
                    self.banner = Some(Banner::Error(format!(
                        "Could not update session before closing: {e}"
                    )));
                    cx.notify();
                    return;
                }
                let mut emptied = false;
                for id in &ids {
                    if self.force_close_tab(*id) {
                        emptied = true;
                    }
                }
                if emptied || self.tabs.is_empty() {
                    if !self.settings().remember_session && cx.windows().len() <= 1 {
                        let store = crate::ui::lock_shared(&self.shared).store.clone();
                        let _ = store.clear_session();
                    }
                    self.session_dirty_at = None;
                    self.session_first_dirty_at = None;
                    self.force_close = true;
                    window.remove_window();
                } else {
                    self.session_dirty_at = None;
                    self.session_first_dirty_at = None;
                    cx.notify();
                }
            }
            SaveCompletion::CloseWindow => {
                if let Err(e) = self.save_session_excluding(true, &[], cx) {
                    self.banner = Some(Banner::Error(format!(
                        "Could not update session before closing: {e}"
                    )));
                    cx.notify();
                    return;
                }
                if !self.settings().remember_session && cx.windows().len() <= 1 {
                    let s = crate::ui::lock_shared(&self.shared);
                    let _ = s.store.clear_session();
                }
                self.session_dirty_at = None;
                self.session_first_dirty_at = None;
                self.force_close = true;
                window.remove_window();
            }
        }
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

    pub fn begin_save_tabs(
        &mut self,
        jobs: Vec<(u64, bool)>,
        completion: Option<SaveCompletion>,
        cx: &mut Context<Self>,
    ) {
        self.save_queue.extend(jobs);
        if completion.is_some() {
            self.pending_completion = completion;
        }
        self.pump_save_queue(cx);
    }

    pub(crate) fn pump_save_queue(&mut self, cx: &mut Context<Self>) {
        if self.save_in_flight {
            return;
        }
        loop {
            let Some((tab_id, force_dialog)) = self.save_queue.front().copied() else {
                self.finish_save_completion(cx);
                return;
            };
            let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
                self.save_queue.pop_front();
                continue;
            };
            if !self.tabs[idx].dirty && !force_dialog {
                self.save_queue.pop_front();
                continue;
            }
            let existing_path = self.tabs[idx].path.clone();
            let detect_existing = force_dialog || existing_path.is_none();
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
                self.pending_save_conflict = Some(SaveConflict {
                    tab_id,
                    path: existing.to_path_buf(),
                });
                cx.notify();
                return;
            }
            self.save_conflict_confirmed = None;
            let path = if detect_existing {
                let current_name = self.tabs[idx].save_dialog_filename();
                let Some(file) = rfd::FileDialog::new()
                    .set_title("Save As")
                    .set_file_name(&current_name)
                    .add_filter("Text files", &["txt", "md", "rs", "log", "json", "toml"])
                    .add_filter("All files", &["*"])
                    .save_file()
                else {
                    // Dialog cancelled: the close/save sequence aborts.
                    // Say so instead of silently dropping the completion.
                    self.banner = Some(Banner::Error(
                        match &self.pending_completion {
                            Some(SaveCompletion::CloseTabs(_)) => "Save cancelled — tab left open.",
                            Some(SaveCompletion::CloseWindow) => {
                                "Save cancelled — window left open."
                            }
                            None => "Save cancelled.",
                        }
                        .to_owned(),
                    ));
                    self.save_queue.clear();
                    self.pending_completion = None;
                    cx.notify();
                    return;
                };
                file
            } else {
                existing_path.unwrap()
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
                        view.update(cx, |v, cx| v.apply_save_result(outcome, cx));
                    }
                });
            })
            .detach();
            return;
        }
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

    fn apply_save_result(&mut self, outcome: SaveOutcome, cx: &mut Context<Self>) {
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
            }
            Err(e) => {
                self.banner = Some(Banner::Error(format!(
                    "Could not save {}: {e}",
                    outcome.path.display()
                )));
                // Nothing was written, so whatever waited on this save
                // (closing the tab or window) must not happen.
                self.save_queue.clear();
                self.pending_completion = None;
            }
        }
        self.pump_save_queue(cx);
        cx.notify();
    }

    fn finish_save_completion(&mut self, cx: &mut Context<Self>) {
        let Some(completion) = self.pending_completion.take() else {
            return;
        };
        let edited_since = self.tabs.iter().any(|t| {
            t.has_unsaved_changes()
                && match &completion {
                    SaveCompletion::CloseTabs(ids) => ids.contains(&t.id),
                    SaveCompletion::CloseWindow => true,
                }
        });
        if edited_since {
            self.banner = Some(Banner::Error(
                "Left open: the text changed while it was being saved.".to_owned(),
            ));
            cx.notify();
            return;
        }
        match completion {
            SaveCompletion::CloseTabs(ids) => {
                let mut emptied = false;
                for id in &ids {
                    if self.force_close_tab(*id) {
                        emptied = true;
                    }
                }
                if emptied || self.tabs.is_empty() {
                    self.close_window_after_last_tab(None, cx);
                    return;
                }
                self.mark_session_dirty();
            }
            SaveCompletion::CloseWindow => {
                self.session_dirty_at = None;
                self.session_first_dirty_at = None;
                if cx.windows().len() <= 1 {
                    if self.settings().remember_session {
                        // Every tab was just saved to its own file.
                        if let Err(e) = self.save_session_all(cx) {
                            eprintln!("scintilla-notepad: session not saved on close: {e}");
                        }
                    } else {
                        let s = crate::ui::lock_shared(&self.shared);
                        let _ = s.store.clear_session();
                    }
                } else {
                    self.mark_other_window_session_dirty(cx);
                }
                self.force_close = true;
                if let Some(handle) = self.window_handle {
                    let _ = handle.update(cx, |_view, window, _cx| {
                        window.remove_window();
                    });
                }
            }
        }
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
        if self
            .save_queue
            .front()
            .is_some_and(|(id, _)| *id == conflict.tab_id)
        {
            self.save_queue.pop_front();
        }
        self.resume_queue_after_reload = true;
        self.reload_tab_from_disk(&conflict.path, cx);
    }

    /// Save As: reopen the same save with the dialog so it lands on a
    /// path the user picks explicitly.
    pub(crate) fn resolve_save_conflict_save_as(&mut self, cx: &mut Context<Self>) {
        let Some(conflict) = self.pending_save_conflict.take() else {
            return;
        };
        self.dismiss_external_banner_for(&conflict.path);
        if self
            .save_queue
            .front()
            .is_some_and(|(id, _)| *id == conflict.tab_id)
        {
            self.save_queue.pop_front();
            self.save_queue.push_front((conflict.tab_id, true));
        }
        self.pump_save_queue(cx);
        cx.notify();
    }

    /// Cancel: drop the queued saves and any close that was waiting on
    /// them; the tabs stay open.
    pub(crate) fn cancel_save_conflict(&mut self, cx: &mut Context<Self>) {
        if self.pending_save_conflict.take().is_none() {
            return;
        }
        self.save_queue.clear();
        self.pending_completion = None;
        self.banner = Some(Banner::Error("Save cancelled.".to_owned()));
        cx.notify();
    }

    pub fn save_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.begin_save_tabs(vec![(id, false)], None, cx);
    }

    pub fn save_as_active(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.active_tab().map(|t| t.id) else {
            return;
        };
        self.begin_save_tabs(vec![(id, true)], None, cx);
    }

    pub fn save_all(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let jobs: Vec<(u64, bool)> = self
            .tabs
            .iter()
            .filter(|t| t.dirty)
            .map(|t| (t.id, false))
            .collect();
        self.begin_save_tabs(jobs, None, cx);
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
