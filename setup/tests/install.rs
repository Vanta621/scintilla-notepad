//! Installs into a temporary folder and a registry test key, never into the
//! user's own. Each test removes exactly what it created.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use scintilla_setup::install::{self, Target, UNINSTALL_KEY};
use scintilla_setup::shell;

const SETUP: &str = env!("CARGO_BIN_EXE_scintilla-setup");

struct Sandbox {
    root: PathBuf,
    target: Target,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "scintilla-setup-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        let root = std::env::temp_dir().join(name);
        fs::create_dir(&root).expect("a folder that did not exist");
        let target = Target::sandbox(&root).expect("sandbox");
        Self { root, target }
    }

    /// Every key and value the test hive holds, as `reg query` prints them.
    fn registry(&self) -> String {
        let name = self.root.file_name().expect("name").to_string_lossy();
        let out = Command::new("reg")
            .args([
                "query",
                &format!(r"HKCU\Software\ScintillaTest\{name}"),
                "/s",
            ])
            .output()
            .expect("reg query");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn value(&self, key: &str, name: &str) -> Option<String> {
        self.target.hive.string(key, name).expect("read")
    }

    fn set(&self, key: &str, name: &str, value: &str) {
        self.target
            .hive
            .set_string(key, name, value)
            .expect("write");
    }

    fn install(&self, app: &[u8]) {
        install::install(&self.target, app, b"uninstaller").expect("install");
    }

    /// Uninstall as a program that is not one of the installed files.
    fn uninstall(&self, wipe: bool) {
        let elsewhere = std::env::current_exe().expect("test exe");
        let left = install::uninstall(&self.target, wipe, &elsewhere).expect("uninstall");
        assert_eq!(left, None);
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = self.target.hive.delete_sandbox();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn install_writes_the_files_and_every_registration() {
    let sandbox = Sandbox::new("fresh");
    sandbox.install(b"application");
    let exe = sandbox.target.app_exe().display().to_string();
    let open = format!("\"{exe}\" -- \"%1\"");

    assert_eq!(fs::read(&exe).expect("app"), b"application");
    assert_eq!(
        fs::read(sandbox.target.uninstall_exe()).expect("uninstaller"),
        b"uninstaller"
    );
    assert!(sandbox.target.shortcut.is_file());

    let application = r"Software\Classes\Applications\scintilla-notepad.exe";
    let command = |key: &str| sandbox.value(&format!(r"{key}\shell\open\command"), "");
    assert_eq!(command(application), Some(open.clone()));
    assert_eq!(command(r"Software\Classes\Scintilla.TextFile"), Some(open));
    for key in [application, r"Software\Classes\Scintilla.TextFile"] {
        let icon = sandbox.value(&format!(r"{key}\DefaultIcon"), "");
        assert_eq!(icon, Some(format!("{exe},0")), "{key}");
        assert_eq!(sandbox.value(key, "DefaultIcon"), None, "{key}");
    }
    for ext in install::EXTENSIONS {
        let offered = format!(r"Software\Classes\{ext}\OpenWithProgids");
        assert_eq!(
            sandbox.value(&offered, "Scintilla.TextFile"),
            Some(String::new())
        );
        assert_eq!(
            sandbox.value(r"Software\Scintilla\Capabilities\FileAssociations", ext),
            Some("Scintilla.TextFile".to_owned())
        );
    }
    assert_eq!(
        sandbox.value(r"Software\RegisteredApplications", "Scintilla"),
        Some(r"Software\Scintilla\Capabilities".to_owned())
    );
    let app_paths = r"Software\Microsoft\Windows\CurrentVersion\App Paths\scintilla-notepad.exe";
    assert_eq!(sandbox.value(app_paths, ""), Some(exe.clone()));

    let entry = |name: &str| sandbox.value(UNINSTALL_KEY, name);
    assert_eq!(entry("DisplayName").as_deref(), Some("Scintilla"));
    assert_eq!(entry("DisplayVersion").as_deref(), Some(install::VERSION));
    assert_eq!(entry("DisplayIcon"), Some(format!("{exe},0")));
    let uninstall = entry("UninstallString").expect("UninstallString");
    assert!(
        uninstall.contains("uninstall.exe\" --uninstall"),
        "{uninstall}"
    );
    assert_eq!(
        entry("QuietUninstallString"),
        Some(format!("{uninstall} /S"))
    );
    let dump = sandbox.registry();
    for (name, value) in [
        ("EstimatedSize", "0x1"),
        ("NoModify", "0x1"),
        ("NoRepair", "0x1"),
    ] {
        assert!(
            dump.lines()
                .any(|line| { line.split_whitespace().eq([name, "REG_DWORD", value]) }),
            "{name} missing from\n{dump}"
        );
    }
}

#[test]
fn a_second_install_changes_nothing_and_an_upgrade_replaces_the_app() {
    let sandbox = Sandbox::new("again");
    sandbox.install(b"application");
    let registry = sandbox.registry();
    sandbox.install(b"application");
    assert_eq!(sandbox.registry(), registry);
    let mut files: Vec<String> = fs::read_dir(&sandbox.target.install_dir)
        .expect("list")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, ["scintilla-notepad.exe", "uninstall.exe"]);

    sandbox.install(b"a newer application");
    assert_eq!(
        fs::read(sandbox.target.app_exe()).expect("app"),
        b"a newer application"
    );
}

#[test]
fn an_upgrade_drops_the_stray_icon_values() {
    let sandbox = Sandbox::new("icons");
    let keys = [
        r"Software\Classes\Applications\scintilla-notepad.exe",
        r"Software\Classes\Scintilla.TextFile",
    ];
    for key in keys {
        sandbox.set(key, "DefaultIcon", r"C:\old\scintilla-notepad.exe,0");
    }
    sandbox.install(b"application");
    for key in keys {
        assert_eq!(sandbox.value(key, "DefaultIcon"), None, "{key}");
    }
    sandbox.uninstall(false);
    for key in keys {
        assert!(!sandbox.target.hive.exists(key).expect("query"), "{key}");
    }
}

#[test]
fn uninstall_takes_back_only_what_is_ours() {
    let sandbox = Sandbox::new("remove");
    sandbox.set(r"Software\Classes\.txt\OpenWithProgids", "Other.Editor", "");
    sandbox.set(
        r"Software\RegisteredApplications",
        "Other",
        "Software\\Other",
    );
    sandbox.install(b"application");
    fs::create_dir_all(&sandbox.target.data_dir).expect("data");
    fs::write(sandbox.target.data_dir.join("settings.json"), "{}").expect("settings");
    let theirs = sandbox.target.install_dir.join("notes.txt");
    fs::write(&theirs, "the user's own").expect("foreign file");
    let previous = sandbox
        .target
        .install_dir
        .join("scintilla-notepad.previous.exe");
    fs::write(&previous, "old").expect("previous");

    sandbox.uninstall(false);

    assert!(!sandbox.target.app_exe().exists());
    assert!(!sandbox.target.uninstall_exe().exists());
    assert!(!previous.exists());
    assert!(!sandbox.target.shortcut.exists());
    assert!(theirs.is_file(), "a file we did not install stays");
    assert!(sandbox.target.data_dir.join("settings.json").is_file());
    let left = sandbox.registry();
    assert!(
        !left.to_lowercase().contains("scintilla.textfile"),
        "{left}"
    );
    assert!(!left.contains("scintilla-notepad.exe"), "{left}");
    for key in [UNINSTALL_KEY, r"Software\Scintilla"] {
        assert!(!sandbox.target.hive.exists(key).expect("query"), "{key}");
    }
    assert_eq!(
        sandbox.value(r"Software\Classes\.txt\OpenWithProgids", "Other.Editor"),
        Some(String::new())
    );
    assert_eq!(
        sandbox.value(r"Software\RegisteredApplications", "Other"),
        Some("Software\\Other".to_owned())
    );
    // Removing what is already gone is not an error.
    sandbox.uninstall(false);
}

#[test]
fn settings_are_deleted_only_on_request_and_an_empty_folder_goes() {
    let sandbox = Sandbox::new("wipe");
    sandbox.install(b"application");
    fs::create_dir_all(sandbox.target.data_dir.join("session")).expect("data");
    sandbox.uninstall(true);
    assert!(!sandbox.target.data_dir.exists());
    assert!(!sandbox.target.install_dir.exists());
}

#[test]
fn legacy_handlers_go_unless_they_are_someone_elses_or_chosen() {
    let sandbox = Sandbox::new("legacy");
    let ours = r#""C:\old\Scintilla-Notepad.exe" "%1""#;
    let command = |auto: &str| format!(r"Software\Classes\{auto}\shell\open\command");
    let exts = r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts";
    sandbox.set(&command("txt_auto_file"), "", ours);
    sandbox.set(&command("log_auto_file"), "", r#""C:\other.exe" "%1""#);
    sandbox.set(&command("md_auto_file"), "", ours);
    sandbox.set(&format!(r"{exts}\.md\UserChoice"), "ProgId", "md_auto_file");
    sandbox.set(
        &format!(r"{exts}\.txt\OpenWithProgids"),
        "txt_auto_file",
        "",
    );
    let history = format!(r"{exts}\.txt\OpenWithList");
    sandbox.set(&history, "a", "other.exe");
    sandbox.set(&history, "b", "scintilla-notepad.exe");
    sandbox.set(&history, "MRUList", "ba");

    sandbox.install(b"application");

    let exists = |auto: &str| {
        sandbox
            .target
            .hive
            .exists(&format!(r"Software\Classes\{auto}"))
            .expect("query")
    };
    assert!(!exists("txt_auto_file"));
    assert!(exists("log_auto_file"), "another program's handler");
    assert!(exists("md_auto_file"), "the user's current choice");
    assert_eq!(
        sandbox.value(&format!(r"{exts}\.md\UserChoice"), "ProgId"),
        Some("md_auto_file".to_owned())
    );
    assert_eq!(sandbox.value(&history, "a"), Some("other.exe".to_owned()));
    assert_eq!(sandbox.value(&history, "b"), None);
    assert_eq!(sandbox.value(&history, "MRUList"), Some("a".to_owned()));
}

fn system_program(name: &str) -> Vec<u8> {
    let root = std::env::var_os("SystemRoot").expect("SystemRoot");
    fs::read(Path::new(&root).join("System32").join(name)).expect("system program")
}

/// Kills only the process this test started.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(exe: &Path) -> Running {
    let child = Command::new(exe)
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("start");
    Running(child)
}

fn pack(sandbox: &Sandbox, app: &[u8]) -> PathBuf {
    let app_path = sandbox.root.join("app.bin");
    let setup = sandbox.root.join("scintilla-setup.exe");
    fs::write(&app_path, app).expect("payload");
    let status = Command::new(SETUP)
        .arg("--pack")
        .args([&app_path, &setup])
        .status()
        .expect("pack");
    assert!(status.success());
    setup
}

fn silent(program: &Path, sandbox: &Sandbox) -> Option<i32> {
    Command::new(program)
        .args(["/S", "--test-root"])
        .arg(&sandbox.root)
        .status()
        .expect("run")
        .code()
}

#[test]
fn a_running_app_stops_a_silent_install_without_touching_it() {
    let sandbox = Sandbox::new("busy");
    let ping = system_program("PING.EXE");
    let setup = pack(&sandbox, &ping);
    assert_eq!(silent(&setup, &sandbox), Some(0));

    let app = sandbox.target.app_exe();
    let running = start(&app);
    assert!(shell::in_use(&app).expect("probe"));
    assert_eq!(silent(&setup, &sandbox), Some(2));
    assert_eq!(silent(&sandbox.target.uninstall_exe(), &sandbox), Some(2));
    assert!(sandbox.target.hive.exists(UNINSTALL_KEY).expect("query"));
    drop(running);
    assert!(!shell::in_use(&app).expect("probe"));
}

#[test]
fn the_installed_uninstaller_removes_itself() {
    let sandbox = Sandbox::new("self");
    let setup = pack(&sandbox, b"application");
    assert_eq!(silent(&setup, &sandbox), Some(0));
    let uninstaller = sandbox.target.uninstall_exe();
    // The stub, not the whole package.
    assert_eq!(
        fs::metadata(&uninstaller).expect("stub").len(),
        fs::metadata(SETUP).expect("built").len()
    );

    assert_eq!(silent(&uninstaller, &sandbox), Some(0));
    let deadline = Instant::now() + Duration::from_secs(30);
    while sandbox.target.install_dir.exists() {
        assert!(Instant::now() < deadline, "the folder is still there");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!sandbox.target.hive.exists(UNINSTALL_KEY).expect("query"));
}

#[test]
fn a_program_with_nothing_packed_refuses_to_install() {
    let sandbox = Sandbox::new("empty");
    assert_eq!(silent(Path::new(SETUP), &sandbox), Some(1));
    assert!(!sandbox.target.install_dir.exists());
}

/// Drives the real dialogs, which appear on screen for a moment:
/// `cargo test -p scintilla-setup --release -- --ignored`.
mod dialogs {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::Controls::{TDM_CLICK_BUTTON, TDM_CLICK_VERIFICATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
    };
    use windows::core::{PCWSTR, w};

    const SETUP_TITLE: &str = "Scintilla Setup";
    const UNINSTALL_TITLE: &str = "Uninstall Scintilla";
    /// The id `ui.rs` gives the first button.
    const FIRST_BUTTON: usize = 100;

    fn window_of(child: &mut Child, title: &str, not: Option<HWND>) -> HWND {
        let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let mut after = None;
            loop {
                // SAFETY: the class and title are NUL-terminated for the call.
                let next =
                    unsafe { FindWindowExW(None, after, w!("#32770"), PCWSTR(title.as_ptr())) };
                let Ok(found) = next else { break };
                let mut pid = 0;
                // SAFETY: `pid` receives the owner of a window just found.
                unsafe { GetWindowThreadProcessId(found, Some(&mut pid)) };
                if pid == child.id() && Some(found) != not {
                    // Let the dialog finish building before it is sent to.
                    std::thread::sleep(Duration::from_millis(300));
                    return found;
                }
                after = Some(found);
            }
            let exited = child.try_wait().expect("poll");
            assert!(exited.is_none(), "exited without a dialog: {exited:?}");
            assert!(Instant::now() < deadline, "no dialog appeared");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn post(window: HWND, message: u32, wparam: usize) {
        // SAFETY: a plain window message carrying no pointers.
        unsafe { PostMessageW(Some(window), message, WPARAM(wparam), LPARAM(0)) }.expect("post");
    }

    fn open(program: &Path, sandbox: &Sandbox) -> Running {
        Running(
            Command::new(program)
                .arg("--test-root")
                .arg(&sandbox.root)
                .spawn()
                .expect("run"),
        )
    }

    fn exit_code(program: &mut Running) -> Option<i32> {
        program.0.wait().expect("wait").code()
    }

    #[test]
    #[ignore = "puts dialogs on screen"]
    fn every_dialog_opens_and_its_answers_are_honoured() {
        let sandbox = Sandbox::new("dialogs");
        let setup = pack(&sandbox, &system_program("PING.EXE"));

        let mut install = open(&setup, &sandbox);
        post(window_of(&mut install.0, SETUP_TITLE, None), WM_CLOSE, 0);
        assert_eq!(exit_code(&mut install), Some(0));
        assert!(sandbox.target.app_exe().is_file());

        let app = start(&sandbox.target.app_exe());
        let mut blocked = open(&setup, &sandbox);
        post(window_of(&mut blocked.0, SETUP_TITLE, None), WM_CLOSE, 0);
        assert_eq!(exit_code(&mut blocked), Some(3));
        drop(app);

        let uninstaller = sandbox.target.uninstall_exe();
        fs::create_dir_all(&sandbox.target.data_dir).expect("data");
        let mut cancelled = open(&uninstaller, &sandbox);
        let asked = window_of(&mut cancelled.0, UNINSTALL_TITLE, None);
        post(asked, WM_CLOSE, 0);
        assert_eq!(exit_code(&mut cancelled), Some(3));
        assert!(sandbox.target.app_exe().is_file());

        let mut confirmed = open(&uninstaller, &sandbox);
        let asked = window_of(&mut confirmed.0, UNINSTALL_TITLE, None);
        post(asked, TDM_CLICK_VERIFICATION.0 as u32, 1);
        post(asked, TDM_CLICK_BUTTON.0 as u32, FIRST_BUTTON);
        post(
            window_of(&mut confirmed.0, UNINSTALL_TITLE, Some(asked)),
            WM_CLOSE,
            0,
        );
        assert_eq!(exit_code(&mut confirmed), Some(0));
        assert!(!sandbox.target.data_dir.exists(), "the box was ticked");
        let deadline = Instant::now() + Duration::from_secs(30);
        while sandbox.target.install_dir.exists() {
            assert!(Instant::now() < deadline, "the folder is still there");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
