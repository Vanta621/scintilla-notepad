//! Printing and Page Setup.
//!
//! The pure layout engine lives in [`layout`]; the Win32 dialogs and GDI
//! spooler live in `win32`, where every `unsafe` block of this feature is
//! isolated behind the safe [`run_task`] entry point. The UI thread only
//! snapshots plain data ([`PrintJob`] / [`PageSetupJob`]) and applies the
//! [`PrintTaskResult`] that comes back.

pub mod layout;

#[cfg(windows)]
mod win32;

use crate::session::PageSetupSettings;

/// A print action: the document snapshot plus everything the worker
/// needs to lay it out and spool it.
#[derive(Clone, Debug)]
pub struct PrintJob {
    /// Owner window handle, captured on the UI thread as an isize so the
    /// job stays `Send` (windows-rs handle wrappers are not).
    pub hwnd: isize,
    /// Document title for the spooler and the `&f` header/footer token.
    pub title: String,
    /// Whole document text, LF-normalised.
    pub text: ropey::Rope,
    /// Selected text, when the editor had a selection at snapshot time.
    pub selection: Option<String>,
    pub font_family: String,
    /// Typographic points, as stored in settings.
    pub font_size_pt: f32,
    pub setup: PageSetupSettings,
}

/// A Page Setup action: just the owner window and the current settings.
#[derive(Clone, Debug)]
pub struct PageSetupJob {
    pub hwnd: isize,
    pub setup: PageSetupSettings,
}

/// What the worker thread hands back to the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub enum PrintTaskResult {
    Printed,
    PrintCancelled,
    /// The dialog's new margins/orientation, to persist.
    PageSetup(PageSetupSettings),
    PageSetupCancelled,
    Error(String),
}

/// One dialog + spooler run.
#[derive(Clone, Debug)]
pub enum PrintTask {
    Print(PrintJob),
    PageSetup(PageSetupJob),
}

/// Blocking entry point for the worker thread: opens the modal dialog
/// and spools the job. Never call this on the UI thread.
pub fn run_task(task: PrintTask) -> PrintTaskResult {
    #[cfg(windows)]
    {
        win32::run_task(task)
    }
    #[cfg(not(windows))]
    {
        let _ = task;
        PrintTaskResult::Error("Printing is only supported on Windows.".to_owned())
    }
}
