//! Closing tabs and windows. Clean tabs go at once; unsaved ones are
//! decided one at a time, each on screen while it is asked about.

use gpui::{Context, Window};

use super::{Banner, CloseScope, CloseWalk, RootView, SaveRequest};

/// Shown when an edit arrives after the save that was to precede a close.
const CHANGED_WHILE_SAVING: &str = "Left open: the text changed while it was being saved.";

impl RootView {
    pub fn close_tab_by_id(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.close_tabs_by_ids(vec![id], window, cx);
    }

    /// Close these tabs: the saved ones now, in one session write, then
    /// the unsaved ones one by one.
    pub fn close_tabs_by_ids(
        &mut self,
        mut ids: Vec<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending_confirm.is_some() {
            return;
        }
        ids.retain(|id| self.tabs.iter().any(|t| t.id == *id));
        let several = ids.len() > 1;
        let (unsaved, saved): (Vec<u64>, Vec<u64>) =
            ids.into_iter().partition(|id| self.is_unsaved(*id));
        if !saved.is_empty() {
            self.close_saved_tabs(&saved, Some(window), cx);
            // The pad keeps the next close button under the pointer; after
            // a bulk close there is none to keep there.
            if several {
                self.sidebar_close_pad = 0.0;
            }
        }
        if !unsaved.is_empty() {
            self.start_close_walk(CloseScope::Tabs { several }, unsaved, cx);
        }
    }

    /// Ask about every unsaved tab before this window goes. Nothing closes
    /// until all of them are answered.
    pub(super) fn begin_window_close(&mut self, cx: &mut Context<Self>) {
        if self.pending_confirm.is_some() {
            return;
        }
        let unsaved = self
            .tabs
            .iter()
            .filter(|t| t.has_unsaved_changes())
            .map(|t| t.id)
            .collect();
        self.start_close_walk(CloseScope::Window, unsaved, cx);
    }

    fn is_unsaved(&self, id: u64) -> bool {
        self.tabs
            .iter()
            .any(|t| t.id == id && t.has_unsaved_changes())
    }

    fn start_close_walk(&mut self, scope: CloseScope, ids: Vec<u64>, cx: &mut Context<Self>) {
        self.drop_close_walk();
        self.start_batch_if_idle();
        self.close_walk = Some(CloseWalk {
            scope,
            waiting: ids.into(),
            discarded: Vec::new(),
        });
        self.ask_about_next(None, cx);
    }

    /// Abandon a walk and the saves it had queued; a newer close replaces
    /// it. Every tab it had not reached stays as it is.
    fn drop_close_walk(&mut self) {
        if self.close_walk.take().is_none() {
            return;
        }
        let asking_for_it = self.pending_save_conflict.as_ref().is_some_and(|conflict| {
            self.save_queue
                .front()
                .is_some_and(|r| r.closing && r.tab_id == conflict.tab_id)
        });
        if asking_for_it {
            self.pending_save_conflict = None;
        }
        self.save_queue.retain(|request| !request.closing);
    }

    fn walk_front(&self) -> Option<(CloseScope, u64)> {
        let walk = self.close_walk.as_ref()?;
        Some((walk.scope, *walk.waiting.front()?))
    }

    fn pop_walk(&mut self) {
        if let Some(walk) = &mut self.close_walk {
            walk.waiting.pop_front();
        }
    }

    /// Put the next undecided tab on screen and ask about it, or finish.
    pub(super) fn ask_about_next(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        while let Some((scope, id)) = self.walk_front() {
            match self.tabs.iter().position(|t| t.id == id) {
                Some(idx) if self.tabs[idx].has_unsaved_changes() => {
                    self.show_tab(idx, cx);
                    self.open_confirm(id, cx);
                    return;
                }
                // Saved some other way since it was picked: it still closes.
                Some(_) if scope != CloseScope::Window => self.close_walked_tab(id, cx),
                _ => {}
            }
            self.pop_walk();
        }
        self.finish_close_walk(window, cx);
    }

    /// The modal takes the keyboard when the next frame draws it.
    fn open_confirm(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.open_menu = None;
        self.recent_sub_open = false;
        self.context_menu = None;
        self.tab_menu = None;
        self.status_menu = None;
        self.pending_confirm = Some(tab_id);
        cx.notify();
    }

    /// Save: queue the asked-about tab; the walk goes on when it lands.
    pub fn confirm_save(&mut self, cx: &mut Context<Self>) {
        let Some(tab_id) = self.pending_confirm.take() else {
            return;
        };
        cx.stop_propagation();
        cx.notify();
        self.save_queue.push_back(SaveRequest {
            tab_id,
            force_dialog: false,
            closing: true,
        });
        self.pump_save_queue(cx);
    }

    /// Don't Save. A tab close discards the tab now; a window close only
    /// notes it, so that a later Cancel loses nothing.
    pub fn confirm_dont_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.pending_confirm.take() else {
            return;
        };
        cx.stop_propagation();
        cx.notify();
        let Some((scope, _)) = self.walk_front() else {
            return;
        };
        match scope {
            CloseScope::Window => {
                let version = self
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.buffer.version());
                if let (Some(walk), Some(version)) = (&mut self.close_walk, version) {
                    walk.discarded.push((id, version));
                }
            }
            CloseScope::Tabs { several } => {
                let empties_window = self.tabs.iter().all(|t| t.id == id);
                // Written before the tab goes, so no older autosave can
                // bring the discarded text back.
                if let Err(e) = self.save_session_excluding(empties_window, &[id], cx) {
                    self.banner = Some(Banner::Error(format!(
                        "Could not update session before closing: {e}"
                    )));
                    self.close_walk = None;
                    return;
                }
                self.force_close_tab(id);
                if several {
                    self.sidebar_close_pad = 0.0;
                }
                self.session_dirty_at = None;
                self.session_first_dirty_at = None;
                if empties_window {
                    self.clear_session_if_forgetting(cx);
                    self.close_walk = None;
                    self.force_close = true;
                    window.remove_window();
                    return;
                }
            }
        }
        self.pop_walk();
        self.ask_about_next(Some(window), cx);
    }

    /// Cancel or Esc: stop here, keeping everything still open. Returns
    /// whether there was a question to cancel.
    pub(crate) fn cancel_confirm(&mut self, cx: &mut Context<Self>) -> bool {
        if self.pending_confirm.take().is_none() {
            return false;
        }
        self.close_walk = None;
        cx.notify();
        true
    }

    /// The save the walk was waiting on reached disk.
    pub(super) fn close_walk_saved(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some((scope, front)) = self.walk_front() else {
            return;
        };
        if front != tab_id {
            return;
        }
        if self.is_unsaved(tab_id) {
            self.report_save_failure(CHANGED_WHILE_SAVING.to_owned());
            self.close_walk_skip(tab_id, cx);
            return;
        }
        if scope != CloseScope::Window {
            self.close_walked_tab(tab_id, cx);
        }
        self.pop_walk();
        self.ask_about_next(None, cx);
    }

    /// The tab was not saved, by failure or by choice, and stays open. A
    /// tab close moves on; a window close cannot go on without it.
    pub(super) fn close_walk_skip(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some((scope, front)) = self.walk_front() else {
            return;
        };
        if front != tab_id {
            return;
        }
        if scope == CloseScope::Window {
            self.close_walk = None;
            cx.notify();
        } else {
            self.pop_walk();
            self.ask_about_next(None, cx);
        }
    }

    fn close_walked_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some((CloseScope::Tabs { several }, _)) = self.walk_front() else {
            return;
        };
        self.close_saved_tabs(&[id], None, cx);
        if several {
            self.sidebar_close_pad = 0.0;
        }
    }

    /// Close tabs that hold nothing unsaved.
    fn close_saved_tabs(
        &mut self,
        ids: &[u64],
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.iter().all(|t| ids.contains(&t.id)) {
            for &id in ids {
                self.force_close_tab(id);
            }
            self.close_window_after_last_tab(window, cx);
            return;
        }
        let save_err = self.save_session_excluding(false, ids, cx).err();
        for &id in ids {
            self.force_close_tab(id);
        }
        if let Some(e) = save_err {
            // Clean tabs close despite a failed session write: show the
            // error and retry autosave on the remaining tabs.
            self.banner = Some(Banner::Error(format!("Could not update session: {e}")));
            self.session_retry_after =
                Some(std::time::Instant::now() + super::session_tick::SNAPSHOT_RETRY_DELAY);
            self.mark_session_dirty();
        } else {
            self.session_dirty_at = None;
            self.session_first_dirty_at = None;
        }
        cx.notify();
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
        self.clear_session_if_forgetting(cx);
        self.session_dirty_at = None;
        self.session_first_dirty_at = None;
        self.force_close = true;
        self.remove_own_window(window, cx);
    }

    /// Every unsaved tab of a closing window has been answered.
    fn finish_close_walk(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(walk) = self.close_walk.take() else {
            return;
        };
        if walk.scope != CloseScope::Window {
            return;
        }
        // Anything edited after it was saved or given up keeps the window.
        let changed = self.tabs.iter().any(|t| {
            t.has_unsaved_changes() && !walk.discarded.contains(&(t.id, t.buffer.version()))
        });
        if changed {
            self.report_save_failure(CHANGED_WHILE_SAVING.to_owned());
            cx.notify();
            return;
        }
        if !walk.discarded.is_empty() {
            if let Err(e) = self.save_session_excluding(true, &[], cx) {
                self.banner = Some(Banner::Error(format!(
                    "Could not update session before closing: {e}"
                )));
                cx.notify();
                return;
            }
            self.clear_session_if_forgetting(cx);
        } else if cx.windows().len() > 1 {
            self.mark_other_window_session_dirty(cx);
        } else if self.settings().remember_session {
            // Every tab was just saved to its own file.
            if let Err(e) = self.save_session_all(cx) {
                eprintln!("scintilla-notepad: session not saved on close: {e}");
            }
        } else {
            self.clear_session_if_forgetting(cx);
        }
        self.session_dirty_at = None;
        self.session_first_dirty_at = None;
        self.force_close = true;
        self.remove_own_window(window, cx);
    }

    /// The last window leaves no session behind when none is remembered.
    fn clear_session_if_forgetting(&self, cx: &mut Context<Self>) {
        if self.settings().remember_session || cx.windows().len() > 1 {
            return;
        }
        let store = crate::ui::lock_shared(&self.shared).store.clone();
        if let Err(e) = store.clear_session() {
            eprintln!("scintilla-notepad: session not cleared on close: {e}");
        }
    }

    fn remove_own_window(&self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(window) = window {
            window.remove_window();
        } else if let Some(handle) = self.window_handle {
            // Deferred: this view is borrowed right now, and reaching it
            // through the window handle would borrow it twice and panic.
            cx.defer(move |cx| {
                // An error means the window is already gone.
                handle
                    .update(cx, |_view, window, _cx| window.remove_window())
                    .ok();
            });
        }
    }
}
