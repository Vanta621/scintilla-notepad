#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

//! `scintilla-setup.exe` installs; the copy it leaves as `uninstall.exe`
//! removes.
//!
//! ```text
//! scintilla-setup.exe [/S]
//! uninstall.exe [/S] [--wipe-data]
//! scintilla-setup.exe --pack <scintilla-notepad.exe> <output.exe>   (build step)
//! ```
//!
//! `--test-root <folder>` confines either to that folder and a registry
//! test key. Exit codes: 0 done, 1 failed, 2 Scintilla is running (with
//! `/S`), 3 cancelled.

mod ui;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use scintilla_setup::install::{self, Target};
use scintilla_setup::{package, shell};

const FAILED: u8 = 1;
const APP_RUNNING: u8 = 2;
const CANCELLED: u8 = 3;

#[derive(Debug, Default, PartialEq)]
struct Args {
    silent: bool,
    uninstall: bool,
    wipe_data: bool,
    test_root: Option<PathBuf>,
    /// Application to pack and the file to write.
    pack: Option<(PathBuf, PathBuf)>,
}

/// An unknown argument is an error: a mistyped `--wipe-data` must not turn
/// into a different action.
fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Args, String> {
    let mut args = args.into_iter();
    let mut parsed = Args::default();
    while let Some(arg) = args.next() {
        let mut value = |of: &str| {
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{of} needs a path"))
        };
        match arg.to_str().map(str::to_ascii_lowercase).as_deref() {
            Some("/s" | "--silent") => parsed.silent = true,
            Some("--uninstall") => parsed.uninstall = true,
            Some("--wipe-data") => parsed.wipe_data = true,
            Some("--test-root") => parsed.test_root = Some(value("--test-root")?),
            Some("--pack") => parsed.pack = Some((value("--pack")?, value("--pack")?)),
            _ => return Err(format!("unknown argument {}", arg.display())),
        }
    }
    Ok(parsed)
}

struct Stop {
    code: u8,
    message: Option<String>,
}

fn failed(error: impl std::fmt::Display) -> Stop {
    Stop {
        code: FAILED,
        message: Some(error.to_string()),
    }
}

fn stopped(code: u8) -> Stop {
    Stop {
        code,
        message: None,
    }
}

fn pack(running: &Path, app: &Path, output: &Path) -> Result<(), Stop> {
    let read = |path: &Path| {
        fs::read(path).map_err(|e| failed(format!("Could not read {}: {e}", path.display())))
    };
    let image = read(running)?;
    let stub = package::split(&image).map_err(failed)?.stub;
    let packed = package::join(stub, &read(app)?);
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| failed(format!("Could not create {}: {e}", parent.display())))?;
    }
    fs::write(output, packed)
        .map_err(|e| failed(format!("Could not write {}: {e}", output.display())))
}

/// Block until the installed app is closed; silent runs give up at once.
fn wait_until_closed(target: &Target, silent: bool) -> Result<(), Stop> {
    let exe = target.app_exe();
    while shell::in_use(&exe)
        .map_err(|e| failed(format!("Could not check {}: {e}", exe.display())))?
    {
        if silent {
            return Err(Stop {
                code: APP_RUNNING,
                message: Some("Scintilla is running; close it first.".to_owned()),
            });
        }
        if !ui::app_running().map_err(failed)? {
            return Err(stopped(CANCELLED));
        }
    }
    Ok(())
}

fn run_install(target: &Target, running: &Path, silent: bool) -> Result<(), Stop> {
    let image = fs::read(running).map_err(failed)?;
    let package = package::split(&image).map_err(failed)?;
    let app = package.payload.ok_or_else(|| {
        failed("No application is packed in this program. Build it with scripts\\build-setup.ps1.")
    })?;
    wait_until_closed(target, silent)?;
    let updated = target.app_exe().exists();
    install::install(target, app, package.stub).map_err(failed)?;
    shell::notify_associations();
    if silent {
        return Ok(());
    }
    match ui::installed(install::VERSION, updated, || {
        shell::launch_app(&target.app_exe(), &target.install_dir)
    })
    .map_err(failed)?
    {
        ui::AfterInstall::Launch(result) => {
            result.map_err(|e| failed(format!("Installed, but Scintilla did not start: {e}")))
        }
        ui::AfterInstall::DefaultApps => shell::open_default_apps()
            .map_err(|e| failed(format!("Installed, but Settings did not open: {e}"))),
        ui::AfterInstall::Close => Ok(()),
    }
}

fn run_uninstall(target: &Target, running: &Path, args: &Args) -> Result<(), Stop> {
    let wipe = if args.silent {
        args.wipe_data
    } else {
        ui::confirm_uninstall(args.wipe_data)
            .map_err(failed)?
            .ok_or_else(|| stopped(CANCELLED))?
    };
    wait_until_closed(target, args.silent)?;
    // A working folder inside the installation would keep it from going.
    std::env::set_current_dir(std::env::temp_dir()).map_err(failed)?;
    let own_file = install::uninstall(target, wipe, running).map_err(failed)?;
    shell::notify_associations();
    if !args.silent {
        ui::removed(wipe).map_err(failed)?;
    }
    // Last, so the cleanup is not waiting on an open dialog.
    if let Some(file) = own_file {
        shell::delete_after_exit(&file, &target.install_dir)
            .map_err(|e| failed(format!("Could not remove {}: {e}", file.display())))?;
    }
    Ok(())
}

fn run(args: &Args) -> Result<(), Stop> {
    let running = std::env::current_exe().map_err(failed)?;
    if let Some((app, output)) = &args.pack {
        return pack(&running, app, output);
    }
    let target = match &args.test_root {
        Some(root) => Target::sandbox(root),
        None => Target::current_user(),
    }
    .map_err(failed)?;
    let is_uninstaller = running
        .file_stem()
        .is_some_and(|stem| stem.eq_ignore_ascii_case("uninstall"));
    if args.uninstall || is_uninstaller {
        run_uninstall(&target, &running, args)
    } else {
        run_install(&target, &running, args.silent)
    }
}

fn main() -> ExitCode {
    let (stop, quiet) = match parse(std::env::args_os().skip(1)) {
        Ok(args) => match run(&args) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(stop) => (stop, args.silent || args.pack.is_some()),
        },
        Err(message) => (failed(message), false),
    };
    if let Some(message) = stop.message {
        if quiet {
            eprintln!("{message}");
        } else {
            ui::error(&message);
        }
    }
    ExitCode::from(stop.code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Args, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn switches_parse_in_any_case_and_typos_are_refused() {
        let args = parsed(&["/S", "--uninstall", "--WIPE-DATA"]).expect("parse");
        assert!(args.silent && args.uninstall && args.wipe_data);
        assert!(parsed(&["--silent"]).expect("parse").silent);
        assert_eq!(parsed(&[]).expect("parse"), Args::default());
        assert_eq!(
            parsed(&["--pack", "a.exe", "b.exe"]).expect("parse").pack,
            Some(("a.exe".into(), "b.exe".into()))
        );
        assert!(parsed(&["--wype-data"]).is_err());
        assert!(parsed(&["--test-root"]).is_err());
    }
}
