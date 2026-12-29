//! Document copy and paste: small transfers run at once, large ones on a
//! background thread.

use std::fmt;
use std::sync::Arc;

use gpui::{Context, Window};
use ropey::Rope;

use super::{Banner, RootView};
use crate::cancel::{CancelFlag, CancelOnDrop};
use crate::clipboard::{
    ClipboardError, ClipboardHub, Pasted, Progress, UI_OPEN_BUDGET, WORKER_OPEN_BUDGET,
};

/// From this size a transfer leaves the UI thread.
pub(crate) const BACKGROUND_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;

const PASTE_STALE: &str = "Paste was not applied: the text changed while it was being read.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyIntent {
    Copy,
    Cut,
}

/// A background transfer and how far it has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Transfer {
    Copying(u8),
    Pasting(u8),
}

impl fmt::Display for Transfer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Copying(percent) => write!(f, "Copying to clipboard… {percent}%"),
            Self::Pasting(percent) => write!(f, "Pasting… {percent}%"),
        }
    }
}

/// A large paste being read. Dropping it cancels the read, which releases
/// the system clipboard.
pub(crate) struct PasteJob {
    _owner: CancelOnDrop,
    serial: u64,
    tab_id: u64,
    version: u64,
    /// Where Ctrl+V was pressed; the caret may move while the read runs.
    selection: (usize, usize),
    progress: Progress,
}

impl RootView {
    pub(crate) fn clipboard(&self) -> Arc<ClipboardHub> {
        crate::ui::lock_shared(&self.shared).clipboard.clone()
    }

    /// Copy the document selection. Returns whether it is now held well
    /// enough for Cut to remove it.
    pub(crate) fn copy_selection(&mut self, intent: CopyIntent, cx: &mut Context<Self>) -> bool {
        let Some(tab) = self.active_tab() else {
            return false;
        };
        let byte_len = tab.buffer.selected_byte_len();
        if byte_len == 0 {
            return false;
        }
        let rope = tab.buffer.selected_rope();
        // A paste still reading holds the clipboard; the newer command wins.
        if self.paste_job.take().is_some() {
            self.banner = Some(Banner::Error("Paste cancelled by a new copy.".to_owned()));
            cx.notify();
        }
        let hub = self.clipboard();
        if byte_len < BACKGROUND_CLIPBOARD_BYTES {
            let Err(error) = hub.write_now(rope.clone()) else {
                return true;
            };
            let message = match intent {
                CopyIntent::Cut => format!("Nothing was cut: {error}"),
                CopyIntent::Copy => {
                    hub.keep_in_app(rope);
                    format!("Copied for pasting inside Scintilla only: {error}")
                }
            };
            self.banner = Some(Banner::Error(message));
            cx.notify();
            return false;
        }
        let pending = hub.begin_write(rope);
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_w, async_cx| {
            let result = async_cx
                .background_executor()
                .spawn(async move { hub.run_write(pending) })
                .await;
            async_cx.update(|cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| v.copy_finished(result, cx));
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn copy_finished(&mut self, result: Result<(), ClipboardError>, cx: &mut Context<Self>) {
        match result {
            // A newer copy replaced this one; nothing to report.
            Ok(()) | Err(ClipboardError::Cancelled) => {}
            // The newer clipboard wins inside the app too.
            Err(ClipboardError::Superseded) => {
                self.banner = Some(Banner::Error(
                    "Copy dropped: something else was copied first. Undo restores a cut."
                        .to_owned(),
                ));
            }
            Err(error) => {
                self.banner = Some(Banner::Error(format!(
                    "Not on the Windows clipboard, paste inside Scintilla only: {error}"
                )));
            }
        }
        cx.notify();
    }

    pub(crate) fn paste_into_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hub = self.clipboard();
        if let Some(rope) = hub.internal_rope() {
            self.paste_job = None;
            self.insert_pasted(rope, "", window, cx);
            return;
        }
        // One read at a time.
        if self.paste_job.is_some() {
            return;
        }
        let read = hub.read(
            Some(BACKGROUND_CLIPBOARD_BYTES),
            UI_OPEN_BUDGET,
            &CancelFlag::default(),
            None,
        );
        match read {
            Ok(Pasted::Text(rope)) => {
                let tail = last_char(&rope);
                self.insert_pasted(rope, &tail, window, cx);
            }
            Ok(Pasted::Nothing) => {}
            Ok(Pasted::TooLarge) => self.paste_in_background(window, cx),
            Err(error) => self.report_paste_error(&error, cx),
        }
    }

    fn insert_pasted(
        &mut self,
        rope: Rope,
        inserted: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if rope.len_chars() == 0 {
            return;
        }
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.buffer.insert_rope(rope);
        self.after_edit(window, cx, inserted);
    }

    fn paste_in_background(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else { return };
        let (tab_id, version, selection) = (tab.id, tab.buffer.version(), tab.buffer.selection());
        let owner = CancelOnDrop::default();
        let cancel = owner.flag();
        self.paste_serial += 1;
        let serial = self.paste_serial;
        let progress = Progress::default();
        self.paste_job = Some(PasteJob {
            _owner: owner,
            serial,
            tab_id,
            version,
            selection,
            progress: progress.clone(),
        });
        let hub = self.clipboard();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { hub.read(None, WORKER_OPEN_BUDGET, &cancel, Some(&progress)) })
                .await;
            if let Err(error) = this.update_in(cx, |v, window, cx| {
                v.paste_read(serial, result, window, cx);
            }) {
                eprintln!("scintilla-notepad: paste dropped, its window closed: {error}");
            }
        })
        .detach();
        cx.notify();
    }

    fn paste_read(
        &mut self,
        serial: u64,
        result: Result<Pasted, ClipboardError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.paste_job.take_if(|job| job.serial == serial) else {
            return;
        };
        cx.notify();
        let rope = match result {
            Ok(Pasted::Text(rope)) => rope,
            Ok(Pasted::Nothing | Pasted::TooLarge) | Err(ClipboardError::Cancelled) => return,
            Err(error) => return self.report_paste_error(&error, cx),
        };
        let active = self.active_tab().is_some_and(|t| t.id == job.tab_id);
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| t.id == job.tab_id && t.buffer.version() == job.version)
        else {
            self.banner = Some(Banner::Error(PASTE_STALE.to_owned()));
            return;
        };
        let tail = last_char(&rope);
        tab.buffer.set_selection(job.selection.0, job.selection.1);
        tab.buffer.insert_rope(rope);
        if active {
            self.after_edit(window, cx, &tail);
        } else {
            tab.rev += 1;
            tab.refresh_dirty();
            tab.find_rev = u64::MAX;
            self.mark_session_dirty();
        }
    }

    fn report_paste_error(&mut self, error: &ClipboardError, cx: &mut Context<Self>) {
        self.banner = Some(Banner::Error(format!("Could not paste: {error}")));
        cx.notify();
    }

    /// What the clipboard is busy with, for the on-screen note.
    pub(crate) fn clipboard_activity(&self) -> Option<Transfer> {
        match &self.paste_job {
            Some(job) => Some(Transfer::Pasting(job.progress.percent())),
            None => self.clipboard().write_percent().map(Transfer::Copying),
        }
    }

    /// Cancel a paste whose target changed, and redraw when the note does.
    pub(crate) fn poll_clipboard(&mut self, cx: &mut Context<Self>) {
        let stale = self.paste_job.as_ref().is_some_and(|job| {
            !self
                .tabs
                .iter()
                .any(|t| t.id == job.tab_id && t.buffer.version() == job.version)
        });
        if stale {
            self.paste_job = None;
            self.banner = Some(Banner::Error(PASTE_STALE.to_owned()));
            cx.notify();
        }
        let activity = self.clipboard_activity();
        if activity != self.shown_activity {
            self.shown_activity = activity;
            cx.notify();
        }
    }
}

/// The text `after_edit` looks at to decide on autocorrect.
fn last_char(rope: &Rope) -> String {
    rope.len_chars()
        .checked_sub(1)
        .map(|i| rope.char(i).to_string())
        .unwrap_or_default()
}
