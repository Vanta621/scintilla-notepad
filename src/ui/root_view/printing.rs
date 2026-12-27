//! Print and Page Setup entry points: snapshot plain data on the UI
//! thread, run the modal Win32 dialogs and spooler on a worker thread,
//! then apply the result back on the UI thread via the 50 ms tick.

use gpui::{Context, Window};

use crate::printing::{PageSetupJob, PrintJob, PrintTask, PrintTaskResult};

use super::{Banner, RootView};

impl RootView {
    pub fn print_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.print_dialog_open {
            return;
        }
        let Some(hwnd) = window_hwnd(window) else {
            self.banner = Some(Banner::Error("Printing needs a window handle.".to_owned()));
            cx.notify();
            return;
        };
        let Some(tab) = self.active_tab() else {
            return;
        };
        let text = tab.buffer.snapshot();
        let selection = tab
            .buffer
            .has_selection()
            .then(|| tab.buffer.selected_text());
        let title = tab.display_name().to_string();
        let settings = self.settings();
        let job = PrintJob {
            hwnd,
            title,
            text,
            selection,
            font_family: settings.font_family,
            font_size_pt: settings.font_size,
            setup: settings.page_setup,
        };
        self.start_print_task(PrintTask::Print(job), cx);
    }

    pub fn page_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.print_dialog_open {
            return;
        }
        let Some(hwnd) = window_hwnd(window) else {
            self.banner = Some(Banner::Error(
                "Page Setup needs a window handle.".to_owned(),
            ));
            cx.notify();
            return;
        };
        let job = PageSetupJob {
            hwnd,
            setup: self.settings().page_setup,
        };
        self.start_print_task(PrintTask::PageSetup(job), cx);
    }

    /// The dialogs are modal to this window, so one at a time per view is
    /// enough; the guard also keeps Ctrl+P from stacking dialogs.
    fn start_print_task(&mut self, task: PrintTask, cx: &mut Context<Self>) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::printing::run_task(task));
        });
        self.print_rx = Some(rx);
        self.print_dialog_open = true;
        cx.notify();
    }

    /// Drain the worker result channel; called from the 50 ms tick.
    pub(super) fn poll_print_task(&mut self, cx: &mut Context<Self>) {
        let received = self.print_rx.as_ref().map(|rx| rx.try_recv());
        match received {
            Some(Ok(result)) => {
                self.print_rx = None;
                self.print_dialog_open = false;
                self.apply_print_result(result, cx);
            }
            Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                self.print_rx = None;
                self.print_dialog_open = false;
                self.banner = Some(Banner::Error(
                    "The printing task stopped unexpectedly.".to_owned(),
                ));
                cx.notify();
            }
            _ => {}
        }
    }

    fn apply_print_result(&mut self, result: PrintTaskResult, cx: &mut Context<Self>) {
        match result {
            PrintTaskResult::PageSetup(setup) => {
                self.update_settings(cx, |s| s.page_setup = setup);
            }
            PrintTaskResult::Error(message) => {
                self.banner = Some(Banner::Error(message));
            }
            PrintTaskResult::Printed
            | PrintTaskResult::PrintCancelled
            | PrintTaskResult::PageSetupCancelled => {}
        }
        cx.notify();
    }
}

/// Owner window handle for the common dialogs, as a plain integer so the
/// job can cross to the worker thread.
fn window_hwnd(window: &Window) -> Option<isize> {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(win32) = handle.as_raw()
        {
            return Some(win32.hwnd.get());
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        None
    }
}
