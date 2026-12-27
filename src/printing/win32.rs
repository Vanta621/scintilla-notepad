//! Win32 print / page-setup dialogs and GDI spooling.
//!
//! This is the only file of the printing feature with `unsafe` code: the
//! public [`run_task`] takes plain data, opens the modal common dialogs,
//! and draws the pages produced by [`super::layout`]. Every OS handle is
//! owned by an RAII guard so a cancelled dialog or a mid-spool error can
//! never leak a DC, font, or global memory block.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{GetLastError, GlobalFree, HGLOBAL, HWND, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CLIP_DEFAULT_PRECIS, CreateFontW, DEFAULT_CHARSET, DEFAULT_QUALITY, DeleteDC, DeleteObject,
    GetDeviceCaps, GetTextExtentPoint32W, GetTextMetricsW, HDC, HFONT, HGDIOBJ, HORZRES,
    LOGPIXELSX, LOGPIXELSY, OUT_DEFAULT_PRECIS, PHYSICALHEIGHT, PHYSICALOFFSETX, PHYSICALOFFSETY,
    PHYSICALWIDTH, SelectObject, SetBkMode, TEXTMETRICW, TRANSPARENT, VERTRES,
};
use windows::Win32::Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::WindowsProgramming::MulDiv;
use windows::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, PAGESETUPDLGW, PD_NOCURRENTPAGE, PD_NOSELECTION, PD_PAGENUMS,
    PD_RESULT_PRINT, PD_RETURNDC, PD_SELECTION, PD_USEDEVMODECOPIESANDCOLLATE, PRINTDLGEX_FLAGS,
    PRINTDLGEXW, PRINTPAGERANGE, PSD_INTHOUSANDTHSOFINCHES, PSD_MARGINS, PageSetupDlgW,
    PrintDlgExW, START_PAGE_GENERAL,
};
use windows::Win32::UI::WindowsAndMessaging::IsWindow;
use windows::core::PCWSTR;

use super::{
    PageSetupJob, PrintJob, PrintTask, PrintTaskResult,
    layout::{self, LayoutParams, PageGeometry},
};

use crate::session::PageSetupSettings;

/// Run one print or page-setup task on the caller's worker thread.
pub fn run_task(task: PrintTask) -> PrintTaskResult {
    match task {
        PrintTask::Print(job) => run_print(job),
        PrintTask::PageSetup(job) => run_page_setup(job),
    }
}

/// COM apartment for the common dialogs on this worker thread. Dropping
/// it balances the successful CoInitializeEx; a failed init (already
/// initialised with another mode) is left untouched.
struct ComApartment;

impl ComApartment {
    fn init() -> Option<Self> {
        // SAFETY: first COM call on this dedicated worker thread; the
        // matching CoUninitialize runs in Drop only when this succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        hr.ok().ok().map(|()| Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful CoInitializeEx in init().
        unsafe { CoUninitialize() }
    }
}

/// Owns a printer DC returned by the print dialog.
struct OwnedHdc(HDC);

impl OwnedHdc {
    fn new(hdc: HDC) -> Option<Self> {
        if hdc.0.is_null() {
            None
        } else {
            Some(Self(hdc))
        }
    }
}

impl Drop for OwnedHdc {
    fn drop(&mut self) {
        // SAFETY: this DC came from PrintDlgExW (PD_RETURNDC) and has no
        // other owner; DeleteDC releases it exactly once.
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

/// Owns an HGLOBAL allocated by the common dialogs for us.
struct OwnedGlobal(Option<HGLOBAL>);

impl OwnedGlobal {
    fn new(handle: HGLOBAL) -> Self {
        if handle.0.is_null() {
            Self(None)
        } else {
            Self(Some(handle))
        }
    }
}

impl Drop for OwnedGlobal {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            // SAFETY: comdlg32 allocated this block and handed ownership
            // to the caller; it is freed exactly once here.
            unsafe {
                let _ = GlobalFree(Some(handle));
            }
        }
    }
}

/// A font selected into a DC: restores the previous object and deletes
/// the font on every exit path.
struct SelectedFont {
    hdc: HDC,
    font: HFONT,
    previous: HGDIOBJ,
}

impl SelectedFont {
    fn new(hdc: HDC, font: HFONT) -> Self {
        // SAFETY: hdc is live and font was just created successfully.
        let previous = unsafe { SelectObject(hdc, HGDIOBJ(font.0)) };
        Self {
            hdc,
            font,
            previous,
        }
    }
}

impl Drop for SelectedFont {
    fn drop(&mut self) {
        // SAFETY: restores the object that was selected before and frees
        // the font once; both handles belong to this guard.
        unsafe {
            if !self.previous.0.is_null() {
                SelectObject(self.hdc, self.previous);
            }
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    // Interior NULs would terminate the C string early; the layout engine
    // already sanitizes them, this is the last line of defence.
    text.encode_utf16()
        .filter(|unit| *unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

fn wide_units(text: &str) -> Vec<u16> {
    text.encode_utf16().filter(|unit| *unit != 0).collect()
}

fn last_error(context: &str) -> String {
    // SAFETY: GetLastError reads the calling thread's error slot.
    let code = unsafe { GetLastError() };
    format!("{context} (Windows error {}).", code.0)
}

fn local_date_time() -> (String, String) {
    // SAFETY: GetLocalTime fills a stack struct and has no preconditions.
    let t = unsafe { GetLocalTime() };
    let hour12 = match t.wHour % 12 {
        0 => 12,
        h => h,
    };
    let ampm = if t.wHour < 12 { "AM" } else { "PM" };
    (
        format!("{}/{}/{}", t.wMonth, t.wDay, t.wYear),
        format!("{}:{:02} {ampm}", hour12, t.wMinute),
    )
}

/// Owner window for a common dialog, checked before the call so a dead
/// handle becomes a readable banner instead of E_INVALIDARG.
fn owner_hwnd(hwnd: isize) -> Result<HWND, String> {
    if hwnd == 0 {
        return Err("Printing needs a window handle.".to_owned());
    }
    let handle = HWND(hwnd as *mut c_void);
    // SAFETY: IsWindow only inspects the handle value; passing a stale
    // handle is exactly what it is designed to reject.
    if unsafe { IsWindow(Some(handle)) }.as_bool() {
        Ok(handle)
    } else {
        Err("The window handle for printing is no longer valid.".to_owned())
    }
}

/// PrintDlgExW input. Free of OS calls so the invariants Win32 validates
/// (and reports as E_INVALIDARG) are unit-tested.
fn print_dialog_config(
    hwnd: HWND,
    has_selection: bool,
    ranges: &mut [PRINTPAGERANGE],
) -> PRINTDLGEXW {
    let selection_flag = if has_selection {
        PRINTDLGEX_FLAGS(0)
    } else {
        PD_NOSELECTION
    };
    if let Some(first) = ranges.first_mut() {
        *first = PRINTPAGERANGE {
            nFromPage: 1,
            nToPage: 1,
        };
    }
    PRINTDLGEXW {
        lStructSize: size_of::<PRINTDLGEXW>() as u32,
        hwndOwner: hwnd,
        // PrintDlgExW rejects hook/print-setup flags and requires a valid
        // start page; START_PAGE_GENERAL opens on the General page.
        Flags: PD_RETURNDC | PD_USEDEVMODECOPIESANDCOLLATE | PD_NOCURRENTPAGE | selection_flag,
        nPageRanges: 0,
        nMaxPageRanges: ranges.len() as u32,
        lpPageRanges: ranges.as_mut_ptr(),
        // The real page count depends on the printer DC, which only the
        // dialog returns; accept any range and filter it after layout.
        nMinPage: 1,
        nMaxPage: 9999,
        nCopies: 1,
        nStartPage: START_PAGE_GENERAL,
        ..Default::default()
    }
}

/// PageSetupDlgW input: margins go in as thousandths of an inch.
fn page_setup_dialog_config(hwnd: HWND, setup: &PageSetupSettings) -> PAGESETUPDLGW {
    PAGESETUPDLGW {
        lStructSize: size_of::<PAGESETUPDLGW>() as u32,
        hwndOwner: hwnd,
        Flags: PSD_MARGINS | PSD_INTHOUSANDTHSOFINCHES,
        rtMargin: RECT {
            left: (setup.margin_left * 10) as i32,
            top: (setup.margin_top * 10) as i32,
            right: (setup.margin_right * 10) as i32,
            bottom: (setup.margin_bottom * 10) as i32,
        },
        ..Default::default()
    }
}

fn run_page_setup(job: PageSetupJob) -> PrintTaskResult {
    let _com = ComApartment::init();
    let hwnd = match owner_hwnd(job.hwnd) {
        Ok(hwnd) => hwnd,
        Err(message) => return PrintTaskResult::Error(message),
    };
    let mut dialog = page_setup_dialog_config(hwnd, &job.setup);
    // SAFETY: dialog is fully initialised (size field matches the struct)
    // and lives for the synchronous call; hwndOwner is the live owner.
    let ok = unsafe { PageSetupDlgW(&mut dialog) }.as_bool();
    // The dialog returns fresh hDevMode/hDevNames blocks; free them on
    // every path.
    let _dev_mode = OwnedGlobal::new(dialog.hDevMode);
    let _dev_names = OwnedGlobal::new(dialog.hDevNames);
    if !ok {
        // SAFETY: reads the common-dialog error slot of this thread.
        let code = unsafe { CommDlgExtendedError() };
        return if code.0 == 0 {
            PrintTaskResult::PageSetupCancelled
        } else {
            PrintTaskResult::Error(format!("Page Setup failed (dialog error {:#x}).", code.0))
        };
    }
    // ptPaperSize is in the dialog's units and reflects the chosen
    // orientation; keep the stored one when the printer reports nothing.
    let landscape = if dialog.ptPaperSize.x > 0 && dialog.ptPaperSize.y > 0 {
        dialog.ptPaperSize.x > dialog.ptPaperSize.y
    } else {
        job.setup.landscape
    };
    let hundredths = |value: i32| (value.max(0) / 10) as u32;
    PrintTaskResult::PageSetup(PageSetupSettings {
        margin_left: hundredths(dialog.rtMargin.left),
        margin_top: hundredths(dialog.rtMargin.top),
        margin_right: hundredths(dialog.rtMargin.right),
        margin_bottom: hundredths(dialog.rtMargin.bottom),
        landscape,
        ..job.setup
    })
}

fn run_print(job: PrintJob) -> PrintTaskResult {
    let _com = ComApartment::init();
    let hwnd = match owner_hwnd(job.hwnd) {
        Ok(hwnd) => hwnd,
        Err(message) => return PrintTaskResult::Error(message),
    };
    let mut ranges = [PRINTPAGERANGE::default(); 8];
    let mut dialog = print_dialog_config(hwnd, job.selection.is_some(), &mut ranges);
    // SAFETY: dialog is fully initialised, the page-range array outlives
    // the call, and hwndOwner is the live owner window.
    let result = unsafe { PrintDlgExW(&mut dialog) };
    let _dev_mode = OwnedGlobal::new(dialog.hDevMode);
    let _dev_names = OwnedGlobal::new(dialog.hDevNames);
    if let Err(err) = result {
        return PrintTaskResult::Error(format!("Print dialog failed: {err}"));
    }
    if dialog.dwResultAction != PD_RESULT_PRINT {
        return PrintTaskResult::PrintCancelled;
    }
    let Some(hdc) = OwnedHdc::new(dialog.hDC) else {
        return PrintTaskResult::Error("No printer was selected.".to_owned());
    };
    let text = if dialog.Flags.contains(PD_SELECTION) {
        job.selection
            .clone()
            .unwrap_or_else(|| job.text.to_string())
    } else {
        job.text.to_string()
    };
    let page_ranges: Vec<(usize, usize)> = if dialog.Flags.contains(PD_PAGENUMS) {
        (0..dialog.nPageRanges as usize)
            .filter_map(|i| ranges.get(i))
            .map(|range| (range.nFromPage as usize, range.nToPage as usize))
            .collect()
    } else {
        Vec::new()
    };
    match spool(hdc.0, &job, &text, &page_ranges) {
        Ok(()) => PrintTaskResult::Printed,
        Err(message) => PrintTaskResult::Error(message),
    }
}

fn text_width(hdc: HDC, text: &str) -> i32 {
    let units = wide_units(text);
    if units.is_empty() {
        return 0;
    }
    let mut size = SIZE::default();
    // SAFETY: hdc is the live printer DC and units is a valid slice.
    unsafe {
        let _ = GetTextExtentPoint32W(hdc, &units, &mut size);
    }
    size.cx
}

fn draw_text(hdc: HDC, text: &str, x: i32, y: i32) {
    let units = wide_units(text);
    if units.is_empty() {
        return;
    }
    // SAFETY: hdc is the live printer DC and units is a valid slice.
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::TextOutW(hdc, x, y, &units);
    }
}

fn spool(hdc: HDC, job: &PrintJob, text: &str, ranges: &[(usize, usize)]) -> Result<(), String> {
    // SAFETY: hdc is a valid printer DC owned by the caller for the whole
    // call. Every query below is a synchronous read of device state, and
    // the RAII guards clean up on all exit paths.
    unsafe {
        let dpi_x = GetDeviceCaps(Some(hdc), LOGPIXELSX).max(1);
        let dpi_y = GetDeviceCaps(Some(hdc), LOGPIXELSY).max(1);
        let horz = GetDeviceCaps(Some(hdc), HORZRES);
        let vert = GetDeviceCaps(Some(hdc), VERTRES);
        let off_x = GetDeviceCaps(Some(hdc), PHYSICALOFFSETX);
        let off_y = GetDeviceCaps(Some(hdc), PHYSICALOFFSETY);
        let physical_w = GetDeviceCaps(Some(hdc), PHYSICALWIDTH);
        let physical_h = GetDeviceCaps(Some(hdc), PHYSICALHEIGHT);

        let margin = |hundredths: u32, dpi: i32| MulDiv(hundredths as i32, dpi, 100);
        // Margins are measured from the physical page edge; the DC
        // origin is the printable area, which starts off_x/off_y inside it.
        let left = (margin(job.setup.margin_left, dpi_x) - off_x).max(0);
        let top = (margin(job.setup.margin_top, dpi_y) - off_y).max(0);
        let right_unprintable = (physical_w - (off_x + horz)).max(0);
        let bottom_unprintable = (physical_h - (off_y + vert)).max(0);
        let right_inset = (margin(job.setup.margin_right, dpi_x) - right_unprintable).max(0);
        let bottom_inset = (margin(job.setup.margin_bottom, dpi_y) - bottom_unprintable).max(0);
        let width = (horz - left - right_inset).max(1);
        let height = (vert - top - bottom_inset).max(1);

        let face = wide(&job.font_family);
        let font_height = MulDiv(job.font_size_pt.round() as i32, dpi_y, 72).max(1);
        let font = CreateFontW(
            -font_height,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            DEFAULT_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        );
        if font.0.is_null() {
            return Err("Could not create the print font.".to_owned());
        }
        let _font = SelectedFont::new(hdc, font);

        let mut metrics = TEXTMETRICW::default();
        if !GetTextMetricsW(hdc, &mut metrics).as_bool() {
            return Err(last_error("Could not read the printer font metrics"));
        }
        let line_height = (metrics.tmHeight + metrics.tmExternalLeading).max(1);
        SetBkMode(hdc, TRANSPARENT);

        let measure = |s: &str| text_width(hdc, s);
        let (date, time) = local_date_time();
        let params = LayoutParams {
            geometry: PageGeometry {
                width,
                height,
                line_height,
            },
            tab_width: layout::DEFAULT_TAB_WIDTH,
            header: &job.setup.header,
            footer: &job.setup.footer,
            file_name: &job.title,
            date: &date,
            time: &time,
        };
        let pages = layout::layout_document(text, &params, &measure);
        let page_indices = layout::selected_pages(pages.len(), ranges);
        if page_indices.is_empty() {
            return Err("No pages to print in the selected range.".to_owned());
        }

        let title = wide(&job.title);
        let doc_info = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: PCWSTR(title.as_ptr()),
            ..Default::default()
        };
        if StartDocW(hdc, &doc_info) <= 0 {
            return Err(last_error("Could not start the print job"));
        }
        let outcome = (|| -> Result<(), String> {
            for page_index in page_indices {
                let page = &pages[page_index];
                if StartPage(hdc) <= 0 {
                    return Err(last_error("Could not start a printed page"));
                }
                for line in &page.header {
                    draw_text(hdc, &line.text, left + line.x, top + line.y);
                }
                // Left/center/right segments share one line; count the
                // header band, not its segments.
                let header_lines = i32::from(!page.header.is_empty());
                let mut y = top + header_lines * line_height;
                for line in &page.body {
                    draw_text(hdc, line, left, y);
                    y += line_height;
                }
                for line in &page.footer {
                    draw_text(hdc, &line.text, left + line.x, top + line.y);
                }
                if EndPage(hdc) <= 0 {
                    return Err(last_error("Could not finish a printed page"));
                }
            }
            if EndDoc(hdc) <= 0 {
                return Err(last_error("Could not finish the print job"));
            }
            Ok(())
        })();
        if outcome.is_err() {
            let _ = AbortDoc(hdc);
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::HINSTANCE;

    use super::*;

    fn fake_hwnd() -> HWND {
        HWND(std::ptr::dangling_mut::<c_void>())
    }

    #[test]
    fn print_dialog_inputs_satisfy_win32_preconditions() {
        let mut ranges = [PRINTPAGERANGE::default(); 8];
        let dialog = print_dialog_config(fake_hwnd(), true, &mut ranges);
        assert_eq!(dialog.lStructSize as usize, size_of::<PRINTDLGEXW>());
        assert_eq!(dialog.hwndOwner, fake_hwnd());
        // Win32 rejects any nStartPage other than START_PAGE_GENERAL here.
        assert_eq!(dialog.nStartPage, START_PAGE_GENERAL);
        assert_ne!(dialog.nStartPage, 0);
        assert!(dialog.nCopies >= 1);
        assert_eq!(
            dialog.Flags.0,
            (PD_RETURNDC | PD_USEDEVMODECOPIESANDCOLLATE | PD_NOCURRENTPAGE).0,
            "no hook, print-setup or no-selection flags with a selection"
        );
        assert!(!dialog.lpPageRanges.is_null());
        assert!(dialog.nMaxPageRanges >= 1);
        assert!(dialog.nPageRanges <= dialog.nMaxPageRanges);
        assert!(dialog.nMinPage >= 1);
        assert!(dialog.nMaxPage >= dialog.nMinPage);
        assert_eq!((ranges[0].nFromPage, ranges[0].nToPage), (1, 1));
        assert!((dialog.nMinPage..=dialog.nMaxPage).contains(&ranges[0].nFromPage));
        assert!((dialog.nMinPage..=dialog.nMaxPage).contains(&ranges[0].nToPage));
        assert_eq!(dialog.nPropertyPages, 0);
        assert!(dialog.lphPropertyPages.is_null());
        assert!(dialog.lpCallback.is_none());
        assert_eq!(dialog.hInstance, HINSTANCE::default());
        assert!(dialog.hDC.0.is_null());
        assert!(dialog.hDevMode.0.is_null());
        assert!(dialog.hDevNames.0.is_null());
        assert_eq!(dialog.ExclusionFlags, 0);
        assert_eq!(dialog.Flags2, 0);

        // Without a selection the Selection option is disabled instead.
        let mut ranges = [PRINTPAGERANGE::default(); 8];
        let no_selection = print_dialog_config(fake_hwnd(), false, &mut ranges);
        assert!(no_selection.Flags.contains(PD_NOSELECTION));

        // A missing owner is rejected before IsWindow is asked.
        assert!(owner_hwnd(0).is_err());
    }

    #[test]
    fn page_setup_dialog_inputs_use_thousandths_of_an_inch() {
        let dialog = page_setup_dialog_config(fake_hwnd(), &PageSetupSettings::default());
        assert_eq!(dialog.lStructSize as usize, size_of::<PAGESETUPDLGW>());
        assert_eq!(dialog.hwndOwner, fake_hwnd());
        assert!(dialog.Flags.contains(PSD_MARGINS));
        assert!(dialog.Flags.contains(PSD_INTHOUSANDTHSOFINCHES));
        assert_eq!(dialog.rtMargin.left, 750);
        assert_eq!(dialog.rtMargin.top, 1000);
        assert_eq!(dialog.rtMargin.right, 750);
        assert_eq!(dialog.rtMargin.bottom, 1000);

        let custom = PageSetupSettings {
            margin_left: 50,
            margin_top: 25,
            margin_right: 125,
            margin_bottom: 200,
            ..Default::default()
        };
        let dialog = page_setup_dialog_config(fake_hwnd(), &custom);
        assert_eq!(dialog.rtMargin.left, 500);
        assert_eq!(dialog.rtMargin.top, 250);
        assert_eq!(dialog.rtMargin.right, 1250);
        assert_eq!(dialog.rtMargin.bottom, 2000);
    }
}
