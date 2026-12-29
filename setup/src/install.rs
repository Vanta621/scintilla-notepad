//! What installing writes and uninstalling takes back. The registrations
//! mirror `scripts/install-user.ps1`; change both together.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::registry::Hive;
use crate::shell;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const APP_EXE: &str = "scintilla-notepad.exe";
pub const UNINSTALL_EXE: &str = "uninstall.exe";
/// Left by `install-user.ps1 -BinaryOnly`.
const PREVIOUS_EXE: &str = "scintilla-notepad.previous.exe";
/// Suffix of a file still being written beside its destination.
const STAGING_SUFFIX: &str = ".new";

const APP_NAME: &str = "Scintilla";
const PUBLISHER: &str = "Vanta621";
const PROG_ID: &str = "Scintilla.TextFile";
pub const EXTENSIONS: [&str; 12] = [
    ".txt", ".log", ".md", ".ini", ".cfg", ".json", ".toml", ".csv", ".yml", ".yaml", ".xml", ".rs",
];

const APPLICATION_KEY: &str = r"Software\Classes\Applications\scintilla-notepad.exe";
const PROG_ID_KEY: &str = r"Software\Classes\Scintilla.TextFile";
const VENDOR_KEY: &str = r"Software\Scintilla";
const CAPABILITIES_KEY: &str = r"Software\Scintilla\Capabilities";
const REGISTERED_KEY: &str = r"Software\RegisteredApplications";
const APP_PATH_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\App Paths\scintilla-notepad.exe";
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Scintilla";
const FILE_EXTS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
const RENAME_ATTEMPTS: u32 = 8;
const RENAME_BACKOFF: std::time::Duration = std::time::Duration::from_millis(100);

/// A step that failed, and why.
#[derive(Debug)]
pub struct Failed {
    step: String,
    source: io::Error,
}

impl fmt::Display for Failed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Could not {}: {}", self.step, self.source)
    }
}

impl std::error::Error for Failed {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

fn during<T>(step: impl Into<String>, result: io::Result<T>) -> Result<T, Failed> {
    result.map_err(|source| Failed {
        step: step.into(),
        source,
    })
}

/// Where one installation lives.
pub struct Target {
    pub hive: Hive,
    pub install_dir: PathBuf,
    pub shortcut: PathBuf,
    /// Settings and sessions, kept unless the user asks otherwise.
    pub data_dir: PathBuf,
    /// Set when everything is confined to a test folder and hive.
    pub sandbox: Option<PathBuf>,
}

impl Target {
    pub fn current_user() -> io::Result<Self> {
        let folder = |name: &str| {
            std::env::var_os(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, format!("{name} is not set"))
                })
        };
        let (local, roaming) = (folder("LOCALAPPDATA")?, folder("APPDATA")?);
        Ok(Self {
            hive: Hive::current_user(),
            install_dir: local.join(r"Programs\Scintilla"),
            shortcut: roaming.join(r"Microsoft\Windows\Start Menu\Programs\Scintilla.lnk"),
            data_dir: roaming.join(APP_NAME),
            sandbox: None,
        })
    }

    /// Everything under `root`, registry under a test key named after it.
    pub fn sandbox(root: &Path) -> io::Result<Self> {
        let name = root.file_name().and_then(|n| n.to_str()).unwrap_or("");
        Ok(Self {
            hive: Hive::sandbox(name)?,
            install_dir: root.join(r"Programs\Scintilla"),
            shortcut: root.join("Scintilla.lnk"),
            data_dir: root.join("data"),
            sandbox: Some(root.to_path_buf()),
        })
    }

    pub fn app_exe(&self) -> PathBuf {
        self.install_dir.join(APP_EXE)
    }

    pub fn uninstall_exe(&self) -> PathBuf {
        self.install_dir.join(UNINSTALL_EXE)
    }
}

/// Write beside the destination, then rename over it, so a failure leaves
/// whatever was installed before.
fn write_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut staged = path.as_os_str().to_owned();
    staged.push(format!(".{}{STAGING_SUFFIX}", std::process::id()));
    let staged = PathBuf::from(staged);
    let written = (|| {
        let mut file = fs::File::create(&staged)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let mut attempt = 1;
        loop {
            match fs::rename(&staged, path) {
                // A virus scanner holds a new executable for a moment.
                Err(e) if attempt < RENAME_ATTEMPTS && matches!(e.raw_os_error(), Some(5 | 32)) => {
                    std::thread::sleep(RENAME_BACKOFF);
                    attempt += 1;
                }
                result => return result,
            }
        }
    })();
    if written.is_err() {
        // The first error is the one worth reporting.
        let _ = fs::remove_file(&staged);
    }
    written
}

/// Install, or upgrade in place. Running it again changes nothing.
pub fn install(target: &Target, app: &[u8], uninstaller: &[u8]) -> Result<(), Failed> {
    let dir = &target.install_dir;
    during(format!("create {}", dir.display()), fs::create_dir_all(dir))?;
    for (path, bytes) in [
        (target.app_exe(), app),
        (target.uninstall_exe(), uninstaller),
    ] {
        during(
            format!("write {}", path.display()),
            write_file(&path, bytes),
        )?;
    }
    let size_kib = (app.len() + uninstaller.len()).div_ceil(1024);
    during(
        "register Scintilla",
        register(target, u32::try_from(size_kib).unwrap_or(u32::MAX)),
    )?;
    during(
        "create the Start Menu shortcut",
        shell::create_shortcut(
            &target.shortcut,
            &target.app_exe(),
            "Scintilla - plain-text notepad",
        ),
    )
}

fn register(target: &Target, size_kib: u32) -> io::Result<()> {
    let hive = &target.hive;
    let exe = target.app_exe().display().to_string();
    let folder = target.install_dir.display().to_string();
    let icon = format!("{exe},0");
    let open = format!("\"{exe}\" -- \"%1\"");

    // First, so that a half-finished install can still be removed.
    let mut uninstall = format!("\"{}\" --uninstall", target.uninstall_exe().display());
    if let Some(root) = &target.sandbox {
        uninstall.push_str(&format!(" --test-root \"{}\"", root.display()));
    }
    for (name, value) in [
        ("DisplayName", APP_NAME),
        ("DisplayVersion", VERSION),
        ("Publisher", PUBLISHER),
        ("DisplayIcon", &icon),
        ("InstallLocation", &folder),
        ("UninstallString", &uninstall),
        ("QuietUninstallString", &format!("{uninstall} /S")),
    ] {
        hive.set_string(UNINSTALL_KEY, name, value)?;
    }
    hive.set_dword(UNINSTALL_KEY, "EstimatedSize", size_kib)?;
    hive.set_dword(UNINSTALL_KEY, "NoModify", 1)?;
    hive.set_dword(UNINSTALL_KEY, "NoRepair", 1)?;

    hive.set_string(APPLICATION_KEY, "FriendlyAppName", APP_NAME)?;
    set_icon(hive, APPLICATION_KEY, &icon)?;
    hive.set_string(&format!(r"{APPLICATION_KEY}\shell\open\command"), "", &open)?;
    // Earlier installers added a second "Open with" handler; drop it.
    hive.delete_tree(&format!(r"{APPLICATION_KEY}\SupportedTypes"))?;
    remove_legacy_handlers(hive)?;
    hive.delete_value(APPLICATION_KEY, "NoOpenWith")?;

    hive.set_string(PROG_ID_KEY, "", "Text Document")?;
    set_icon(hive, PROG_ID_KEY, &icon)?;
    hive.set_string(&format!(r"{PROG_ID_KEY}\shell\open\command"), "", &open)?;
    for ext in EXTENSIONS {
        hive.set_string(
            &format!(r"Software\Classes\{ext}\OpenWithProgids"),
            PROG_ID,
            "",
        )?;
    }

    hive.set_string(CAPABILITIES_KEY, "ApplicationName", APP_NAME)?;
    hive.set_string(
        CAPABILITIES_KEY,
        "ApplicationDescription",
        "Plain-text Windows Notepad replacement",
    )?;
    for ext in EXTENSIONS {
        hive.set_string(
            &format!(r"{CAPABILITIES_KEY}\FileAssociations"),
            ext,
            PROG_ID,
        )?;
    }
    hive.set_string(REGISTERED_KEY, APP_NAME, CAPABILITIES_KEY)?;
    hive.set_string(APP_PATH_KEY, "", &exe)?;
    hive.set_string(APP_PATH_KEY, "Path", &folder)
}

/// Explorer reads the icon from a `DefaultIcon` subkey. Earlier installs
/// wrote a value of that name on the key itself, which it ignores.
fn set_icon(hive: &Hive, key: &str, icon: &str) -> io::Result<()> {
    hive.set_string(&format!(r"{key}\DefaultIcon"), "", icon)?;
    hive.delete_value(key, "DefaultIcon")
}

/// Browsing to the exe by hand leaves `<ext>_auto_file` handlers and
/// "Open with" history entries. Remove those that point at Scintilla and
/// are not the user's current choice.
fn remove_legacy_handlers(hive: &Hive) -> io::Result<()> {
    for ext in EXTENSIONS {
        let auto_file = format!("{}_auto_file", ext.trim_start_matches('.'));
        let auto_key = format!(r"Software\Classes\{auto_file}");
        let ours = hive
            .string(&format!(r"{auto_key}\shell\open\command"), "")?
            .is_some_and(|command| command.to_ascii_lowercase().contains(APP_EXE));
        let chosen = hive
            .string(&format!(r"{FILE_EXTS_KEY}\{ext}\UserChoice"), "ProgId")?
            .is_some_and(|id| id.eq_ignore_ascii_case(&auto_file));
        if ours && !chosen {
            hive.delete_value(
                &format!(r"{FILE_EXTS_KEY}\{ext}\OpenWithProgids"),
                &auto_file,
            )?;
            hive.delete_tree(&auto_key)?;
        }

        let history = format!(r"{FILE_EXTS_KEY}\{ext}\OpenWithList");
        let mut letters = String::new();
        for name in hive.value_names(&history)? {
            let mut chars = name.chars();
            let (Some(letter), None) = (chars.next(), chars.next()) else {
                continue;
            };
            if letter.is_ascii_alphabetic()
                && hive
                    .string(&history, &name)?
                    .is_some_and(|value| value.eq_ignore_ascii_case(APP_EXE))
            {
                hive.delete_value(&history, &name)?;
                letters.push(letter);
            }
        }
        if letters.is_empty() {
            continue;
        }
        if let Some(order) = hive.string(&history, "MRUList")? {
            let kept: String = order.chars().filter(|c| !letters.contains(*c)).collect();
            hive.set_string(&history, "MRUList", &kept)?;
        }
    }
    Ok(())
}

fn unregister(hive: &Hive) -> io::Result<()> {
    hive.delete_tree(APPLICATION_KEY)?;
    hive.delete_tree(PROG_ID_KEY)?;
    // The extension keys belong to everyone; only our value goes.
    for ext in EXTENSIONS {
        hive.delete_value(&format!(r"Software\Classes\{ext}\OpenWithProgids"), PROG_ID)?;
    }
    remove_legacy_handlers(hive)?;
    hive.delete_tree(CAPABILITIES_KEY)?;
    hive.delete_if_empty(VENDOR_KEY)?;
    hive.delete_value(REGISTERED_KEY, APP_NAME)?;
    hive.delete_tree(APP_PATH_KEY)?;
    // Last: while this exists, Settings can run the uninstaller again.
    hive.delete_tree(UNINSTALL_KEY)
}

fn absent_is_fine(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn is_ours(name: &str) -> bool {
    let staged = name.ends_with(STAGING_SUFFIX)
        && (name.starts_with(APP_EXE) || name.starts_with(UNINSTALL_EXE));
    staged || [APP_EXE, PREVIOUS_EXE, UNINSTALL_EXE].contains(&name)
}

/// Delete the files we installed, and nothing else in the folder. Returns
/// the running program's own file, which only something else can delete.
fn remove_files(dir: &Path, running: &Path) -> io::Result<Option<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let running = fs::canonicalize(running)?;
    let mut own_file = None;
    for entry in entries {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(is_ours) {
            continue;
        }
        let path = entry.path();
        if fs::canonicalize(&path)? == running {
            own_file = Some(path);
        } else {
            absent_is_fine(fs::remove_file(&path))?;
        }
    }
    if own_file.is_none() {
        match fs::remove_dir(dir) {
            // Someone else's files are in it: it stays.
            Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            result => absent_is_fine(result)?,
        }
    }
    Ok(own_file)
}

/// Remove the installation. `running` is the program doing the removing;
/// when it is one of the installed files its path is returned, to be
/// deleted once it has exited.
pub fn uninstall(
    target: &Target,
    wipe_data: bool,
    running: &Path,
) -> Result<Option<PathBuf>, Failed> {
    during(
        "remove the Start Menu shortcut",
        absent_is_fine(fs::remove_file(&target.shortcut)),
    )?;
    let own_file = during(
        format!("remove {}", target.install_dir.display()),
        remove_files(&target.install_dir, running),
    )?;
    if wipe_data {
        during(
            format!("delete {}", target.data_dir.display()),
            absent_is_fine(fs::remove_dir_all(&target.data_dir)),
        )?;
    }
    during("unregister Scintilla", unregister(&target.hive))?;
    Ok(own_file)
}
