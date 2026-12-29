//! The parts of Windows outside the registry: the Start Menu shortcut,
//! Explorer's association cache, and removing a program that is running.

use std::fs;
use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile,
};
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, WaitForInputIdle};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, SW_SHOWNORMAL};
use windows::core::{Interface, PCWSTR, w};

const ERROR_SHARING_VIOLATION: i32 = 32;
/// Seconds the cleanup waits for this process to let go of its file.
const CLEANUP_ATTEMPTS: u32 = 60;

fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// True while `path` is a program that is running: Windows denies writing
/// to a mapped image.
pub fn in_use(path: &Path) -> io::Result<bool> {
    match fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(true),
        Err(e) => Err(e),
    }
}

pub fn create_shortcut(shortcut: &Path, target: &Path, description: &str) -> io::Result<()> {
    if let Some(parent) = shortcut.parent() {
        fs::create_dir_all(parent)?;
    }
    let (file, exe) = (wide(shortcut), wide(target));
    let folder = wide(target.parent().unwrap_or(target));
    let about: Vec<u16> = description.encode_utf16().chain(Some(0)).collect();
    // SAFETY: COM is initialised on this thread for the whole block, every
    // interface is released before it is uninitialised, and each string is
    // NUL-terminated and outlives its call.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(io::Error::other)?;
        let saved = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(exe.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(folder.as_ptr()))?;
            link.SetIconLocation(PCWSTR(exe.as_ptr()), 0)?;
            link.SetDescription(PCWSTR(about.as_ptr()))?;
            link.cast::<IPersistFile>()?
                .Save(PCWSTR(file.as_ptr()), true)
        })();
        CoUninitialize();
        saved.map_err(io::Error::other)
    }
}

/// Make Explorer re-read "Open with" and Default apps.
pub fn notify_associations() {
    // SAFETY: this event takes no items.
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

/// Launch the installed application and grant it foreground-activation
/// permission while Setup's dialog still owns the foreground, so Windows
/// brings the new window to the front instead of behind the file manager.
pub fn launch_app(exe: &Path, working_dir: &Path) -> io::Result<()> {
    let child = Command::new(exe).current_dir(working_dir).spawn()?;
    // SAFETY: `child.id()` is the live child PID; `AllowSetForegroundWindow`
    // fails harmlessly if this process is not currently foreground.
    let _ = unsafe { AllowSetForegroundWindow(child.id()) };
    // Let the GUI process create and activate its window before the Setup
    // dialog closes and hands focus back to Explorer. Returns immediately for
    // console executables (`WAIT_FAILED`) or once the message loop is idle.
    // SAFETY: `child.as_raw_handle()` is a valid process handle for this call.
    let _ = unsafe { WaitForInputIdle(HANDLE(child.as_raw_handle()), 1500) };
    Ok(())
}

pub fn open_default_apps() -> io::Result<()> {
    // SAFETY: every string is a static NUL-terminated literal.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:defaultapps?registeredAppUser=Scintilla"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW reports failure as a value of 32 or less.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// A running program cannot delete its own file. Leave a windowless `cmd`
/// behind that waits for it to exit, deletes it, and removes `folder` if
/// that left it empty. The paths travel as environment variables, so no
/// character in them is ever read as part of the command.
pub fn delete_after_exit(file: &Path, folder: &Path) -> io::Result<()> {
    let windows = std::env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "SystemRoot is not set"))?;
    let system = Path::new(&windows).join("System32");
    let script = format!(
        "/d /v:off /s /c \"(for /l %i in (1,1,{CLEANUP_ATTEMPTS}) do @if exist \"%SCINTILLA_FILE%\" \
         (del /f /q \"%SCINTILLA_FILE%\" >nul 2>&1 & ping -n 2 127.0.0.1 >nul)) \
         & rmdir \"%SCINTILLA_FOLDER%\" >nul 2>&1\""
    );
    Command::new(system.join("cmd.exe"))
        .raw_arg(script)
        .env("SCINTILLA_FILE", file)
        .env("SCINTILLA_FOLDER", folder)
        // Not inside the folder being removed.
        .current_dir(&system)
        .creation_flags(CREATE_NO_WINDOW.0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
}
