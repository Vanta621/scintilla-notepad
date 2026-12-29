//! The few dialogs setup shows: native task dialogs, no window of its own.

use std::io;

use windows::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOG_NOTIFICATIONS, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0,
    TD_INFORMATION_ICON, TD_WARNING_ICON, TDF_ALLOW_DIALOG_CANCELLATION,
    TDF_VERIFICATION_FLAG_CHECKED, TDN_BUTTON_CLICKED, TaskDialogIndirect,
};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::core::{BOOL, HRESULT, PCWSTR};

const SETUP_TITLE: &str = "Scintilla Setup";
const UNINSTALL_TITLE: &str = "Uninstall Scintilla";
/// Ids of our own buttons; anything else means the dialog was dismissed.
const FIRST: i32 = 100;
const SECOND: i32 = 101;
const THIRD: i32 = 102;

pub enum AfterInstall {
    Launch(io::Result<()>),
    DefaultApps,
    Close,
}

struct Dialog<'a> {
    title: &'a str,
    heading: &'a str,
    body: &'a str,
    buttons: &'a [(i32, &'a str)],
    /// Label and initial state.
    checkbox: Option<(&'a str, bool)>,
    icon: PCWSTR,
}

unsafe extern "system" fn button_callback(
    _hwnd: HWND,
    msg: TASKDIALOG_NOTIFICATIONS,
    wparam: WPARAM,
    _lparam: LPARAM,
    ref_data: isize,
) -> HRESULT {
    if msg == TDN_BUTTON_CLICKED && ref_data != 0 {
        // SAFETY: `ref_data` points to the stack-local `&mut dyn FnMut(i32)`
        // owned by `show_with_callback`, which outlives `TaskDialogIndirect`.
        let handler = unsafe { &mut *(ref_data as *mut &mut dyn FnMut(i32)) };
        handler(wparam.0 as i32);
    }
    S_OK
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The button pressed and whether the box was ticked.
fn show(dialog: &Dialog<'_>) -> windows::core::Result<(i32, bool)> {
    show_with_callback(dialog, None)
}

fn show_with_callback(
    dialog: &Dialog<'_>,
    mut on_button: Option<&mut dyn FnMut(i32)>,
) -> windows::core::Result<(i32, bool)> {
    let (title, heading, body) = (wide(dialog.title), wide(dialog.heading), wide(dialog.body));
    let labels: Vec<Vec<u16>> = dialog.buttons.iter().map(|(_, text)| wide(text)).collect();
    let buttons: Vec<TASKDIALOG_BUTTON> = dialog
        .buttons
        .iter()
        .zip(&labels)
        .map(|(&(id, _), label)| TASKDIALOG_BUTTON {
            nButtonID: id,
            pszButtonText: PCWSTR(label.as_ptr()),
        })
        .collect();
    let checkbox = dialog.checkbox.map(|(label, on)| (wide(label), on));
    let mut flags = TDF_ALLOW_DIALOG_CANCELLATION;
    if checkbox.as_ref().is_some_and(|(_, on)| *on) {
        flags |= TDF_VERIFICATION_FLAG_CHECKED;
    }
    let (pf_callback, lp_callback_data) = match on_button.as_mut() {
        Some(cb) => (Some(button_callback as _), (&raw mut *cb) as isize),
        None => (None, 0),
    };
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: flags,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: dialog.icon,
        },
        pszMainInstruction: PCWSTR(heading.as_ptr()),
        pszContent: PCWSTR(body.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        pszVerificationText: checkbox
            .as_ref()
            .map_or(PCWSTR::null(), |(label, _)| PCWSTR(label.as_ptr())),
        pfCallback: pf_callback,
        lpCallbackData: lp_callback_data,
        ..Default::default()
    };
    let mut pressed = 0;
    let mut ticked = BOOL::default();
    // SAFETY: `config`, `on_button`, and every string and button array they
    // point at stay alive until the modal dialog returns.
    unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, Some(&mut ticked))? };
    Ok((pressed, ticked.as_bool()))
}

/// A plain message box: it has to work even when a task dialog does not.
pub fn error(message: &str) {
    let (text, title) = (wide(message), wide(SETUP_TITLE));
    // SAFETY: both strings are NUL-terminated and outlive the modal call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

/// True to check again.
pub fn app_running() -> windows::core::Result<bool> {
    let (pressed, _) = show(&Dialog {
        title: SETUP_TITLE,
        heading: "Please close Scintilla to continue",
        body: "Windows cannot update or uninstall a program while it is open.\n\n\
               1. Save any files you want to keep, then close all Scintilla windows.\n\
               2. Click Try again below.\n\n\
               Your open tabs will reopen automatically next time unless you turned off \
               session restore in Scintilla's Settings.",
        buttons: &[(FIRST, "Try again"), (SECOND, "Cancel")],
        checkbox: None,
        icon: TD_WARNING_ICON,
    })?;
    Ok(pressed == FIRST)
}

pub fn installed(
    version: &str,
    updated: bool,
    mut on_launch: impl FnMut() -> io::Result<()>,
) -> windows::core::Result<AfterInstall> {
    let heading = if updated {
        format!("Updated Scintilla to {version}")
    } else {
        format!("Installed Scintilla {version}")
    };
    let mut launch_result: Option<io::Result<()>> = None;
    let mut on_button = |id: i32| {
        if id == FIRST && launch_result.is_none() {
            launch_result = Some(on_launch());
        }
    };
    let (pressed, _) = show_with_callback(
        &Dialog {
            title: SETUP_TITLE,
            heading: &heading,
            body: "Scintilla is now in Start (All apps). You can uninstall it anytime from \
                   Settings \u{2192} Apps \u{2192} Installed apps\u{2014}your settings and saved tabs \
                   are kept unless you choose to remove them. To make Scintilla your default for \
                   text files, open Default apps settings below.",
            buttons: &[
                (FIRST, "Launch Scintilla"),
                (SECOND, "Open Default apps settings"),
                (THIRD, "Close"),
            ],
            checkbox: None,
            icon: TD_INFORMATION_ICON,
        },
        Some(&mut on_button),
    )?;
    Ok(match pressed {
        FIRST => AfterInstall::Launch(launch_result.unwrap_or_else(on_launch)),
        SECOND => AfterInstall::DefaultApps,
        _ => AfterInstall::Close,
    })
}

/// `None` when cancelled, otherwise whether to delete settings as well.
pub fn confirm_uninstall(wipe: bool) -> windows::core::Result<Option<bool>> {
    let (pressed, ticked) = show(&Dialog {
        title: UNINSTALL_TITLE,
        heading: "Uninstall Scintilla?",
        body: "This removes the Scintilla app, its Start Menu shortcut, and its file \
               associations for your Windows account.\n\n\
               Your own files (any .txt, .md, or other files you saved in your folders) \
               are never touched.",
        buttons: &[(FIRST, "Uninstall"), (SECOND, "Cancel")],
        checkbox: Some((
            "Also delete Scintilla's app data (%APPDATA%\\Scintilla): app settings and \
             unsaved Untitled tabs only",
            wipe,
        )),
        icon: TD_WARNING_ICON,
    })?;
    Ok((pressed == FIRST).then_some(ticked))
}

pub fn removed(wiped: bool) -> windows::core::Result<()> {
    let body = if wiped {
        "The app, Start Menu shortcut, file associations, and Scintilla's app data folder \
         (%APPDATA%\\Scintilla \u{2014} app settings and unsaved Untitled tabs) have been \
         deleted.\n\n\
         Your own saved files in your folders were not touched."
    } else {
        "The app, Start Menu shortcut, and file associations have been removed.\n\n\
         Scintilla's app settings and any unsaved Untitled tabs were kept in \
         %APPDATA%\\Scintilla in case you reinstall later. Your own saved files in your \
         folders were not touched."
    };
    show(&Dialog {
        title: UNINSTALL_TITLE,
        heading: "Scintilla has been uninstalled",
        body,
        buttons: &[(FIRST, "Close")],
        checkbox: None,
        icon: TD_INFORMATION_ICON,
    })
    .map(drop)
}
