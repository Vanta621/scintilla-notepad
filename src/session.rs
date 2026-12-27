//! Persisted state: `settings.json`, `recent.json`, and the silent
//! session cache under `<config-dir>/session/`.
//!
//! The session cache snapshots unsaved/dirty buffers and untitled tabs
//! (atomically, `.tmp` -> rename) plus a manifest with paths, cursor and
//! scroll positions, so a restart with "remember session" ON restores
//! everything — without ever having written to the user's real files.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::codec;
use crate::file_io::{Encoding, LineEnding};
use crate::theme::{ThemeKind, ThemeStyle};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OpenMode {
    #[default]
    NewTab,
    NewWindow,
}

fn default_true() -> bool {
    true
}
fn default_font_family() -> String {
    "IBM Plex Mono".to_owned()
}
fn default_font_size() -> f32 {
    12.0
}
fn default_margin_horizontal() -> u32 {
    75
}
fn default_margin_vertical() -> u32 {
    100
}
fn default_header() -> String {
    "&f".to_owned()
}
fn default_footer() -> String {
    "Page &p".to_owned()
}

/// Page Setup state. Margins are in hundredths of an inch (classic
/// Notepad's unit; 75 = 0.75 in); header/footer use Notepad's token
/// codes (`&f`, `&p`, `&d`, `&t`, `&l`/`&c`/`&r`, `&&`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PageSetupSettings {
    #[serde(default = "default_margin_horizontal")]
    pub margin_left: u32,
    #[serde(default = "default_margin_vertical")]
    pub margin_top: u32,
    #[serde(default = "default_margin_horizontal")]
    pub margin_right: u32,
    #[serde(default = "default_margin_vertical")]
    pub margin_bottom: u32,
    #[serde(default)]
    pub landscape: bool,
    #[serde(default = "default_header")]
    pub header: String,
    #[serde(default = "default_footer")]
    pub footer: String,
}

impl Default for PageSetupSettings {
    fn default() -> Self {
        Self {
            margin_left: default_margin_horizontal(),
            margin_top: default_margin_vertical(),
            margin_right: default_margin_horizontal(),
            margin_bottom: default_margin_vertical(),
            landscape: false,
            header: default_header(),
            footer: default_footer(),
        }
    }
}

fn default_encoding() -> Encoding {
    Encoding::Utf8
}
fn default_eol() -> LineEnding {
    LineEnding::Crlf
}

/// Convert a stored font size (typographic points, as in Windows Notepad)
/// to GPUI logical pixels: `1 pt = 4/3 px`, scaled by the zoom factor
/// (`1.0` = 100%). So 12 pt at 100% renders at 16.0 px.
pub fn font_size_px(font_size_pt: f32, zoom: f32) -> f32 {
    font_size_pt * (4.0 / 3.0) * zoom
}
fn default_zoom() -> f32 {
    1.0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_true")]
    pub spellcheck: bool,
    #[serde(default = "default_true")]
    pub autocorrect: bool,
    /// Empty string means Auto (Windows user default locale, else en-US).
    #[serde(default)]
    pub spell_language: String,
    #[serde(default = "default_true")]
    pub spell_ignore_urls_paths: bool,
    #[serde(default = "default_true")]
    pub spell_ignore_code_tokens: bool,
    #[serde(default = "default_true")]
    pub spell_ignore_all_caps: bool,
    #[serde(default = "default_true")]
    pub spell_check_repeated_words: bool,
    #[serde(default = "default_true")]
    pub spell_check_double_caps: bool,
    #[serde(default)]
    pub spell_check_sentence_caps: bool,
    #[serde(default)]
    pub spell_check_spacing: bool,
    #[serde(default = "default_true")]
    pub spell_skip_code_files: bool,
    #[serde(default = "default_true")]
    pub autocorrect_double_caps: bool,
    #[serde(default = "default_true")]
    pub autocorrect_sentence_caps: bool,
    #[serde(default)]
    pub autocorrect_repeated_words: bool,
    #[serde(default = "default_true")]
    pub remember_session: bool,
    #[serde(default)]
    pub open_mode: OpenMode,
    #[serde(default = "default_true")]
    pub word_wrap: bool,
    #[serde(default)]
    pub line_numbers: bool,
    #[serde(default)]
    pub highlight_current_line: bool,
    #[serde(default = "default_true")]
    pub status_bar: bool,
    #[serde(default = "default_font_family")]
    pub font_family: String,
    /// "Regular" | "Italic" | "Bold" | "Bold Italic"
    #[serde(default = "default_font_style")]
    pub font_style: String,
    #[serde(default = "default_font_size")]
    pub font_size: f32,
    #[serde(default)]
    pub theme: ThemeKind,
    /// Theme style axis (Default / Lagoon), independent of `theme`
    /// (the mode). Missing in older settings files → Default style.
    #[serde(default)]
    pub theme_style: ThemeStyle,
    #[serde(default = "default_zoom")]
    pub zoom: f32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Tabs along the top instead of the left sidebar panel.
    #[serde(default = "default_true")]
    pub top_tab_bar: bool,
    #[serde(default = "default_true")]
    pub recent_enabled: bool,
    /// Encoding for newly created untitled tabs. Older settings files
    /// have no such key, hence the default (UTF-8, like Notepad).
    #[serde(default = "default_encoding")]
    pub default_encoding: Encoding,
    #[serde(default = "default_eol")]
    pub default_eol: LineEnding,
    /// Page Setup margins/orientation/header/footer. Older settings
    /// files have no such key and get the classic Notepad defaults.
    #[serde(default)]
    pub page_setup: PageSetupSettings,
}

fn default_font_style() -> String {
    "Regular".to_owned()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            spellcheck: true,
            autocorrect: true,
            spell_language: String::new(),
            spell_ignore_urls_paths: true,
            spell_ignore_code_tokens: true,
            spell_ignore_all_caps: true,
            spell_check_repeated_words: true,
            spell_check_double_caps: true,
            spell_check_sentence_caps: false,
            spell_check_spacing: false,
            spell_skip_code_files: true,
            autocorrect_double_caps: true,
            autocorrect_sentence_caps: true,
            autocorrect_repeated_words: false,
            remember_session: true,
            open_mode: OpenMode::NewTab,
            word_wrap: true,
            line_numbers: false,
            highlight_current_line: false,
            status_bar: true,
            font_family: default_font_family(),
            font_style: default_font_style(),
            font_size: default_font_size(),
            theme: ThemeKind::System,
            theme_style: ThemeStyle::System,
            zoom: default_zoom(),
            sidebar_collapsed: false,
            top_tab_bar: true,
            recent_enabled: true,
            default_encoding: default_encoding(),
            default_eol: default_eol(),
            page_setup: PageSetupSettings::default(),
        }
    }
}

impl Settings {
    pub fn spell_options(&self) -> crate::spellcheck::SpellOptions {
        crate::spellcheck::SpellOptions {
            language: self.spell_language.clone(),
            ignore_urls_paths: self.spell_ignore_urls_paths,
            ignore_code_tokens: self.spell_ignore_code_tokens,
            ignore_all_caps: self.spell_ignore_all_caps,
            check_repeated_words: self.spell_check_repeated_words,
            check_double_caps: self.spell_check_double_caps,
            check_sentence_caps: self.spell_check_sentence_caps,
            check_spacing: self.spell_check_spacing,
            skip_code_files: self.spell_skip_code_files,
            autocorrect_double_caps: self.autocorrect_double_caps,
            autocorrect_sentence_caps: self.autocorrect_sentence_caps,
            autocorrect_repeated_words: self.autocorrect_repeated_words,
        }
    }

    /// Clamp loaded values to the same ranges the settings UI enforces,
    /// so a hand-edited or damaged file cannot inject sizes the editor
    /// never produces itself.
    fn sanitize(&mut self) {
        if !self.font_size.is_finite() || self.font_size <= 0.0 {
            self.font_size = default_font_size();
        } else {
            self.font_size = self.font_size.clamp(6.0, 72.0);
        }
        if !self.zoom.is_finite() || self.zoom <= 0.0 {
            self.zoom = default_zoom();
        } else {
            self.zoom = self.zoom.clamp(0.5, 4.0);
        }
        if self.font_family.trim().is_empty() {
            self.font_family = default_font_family();
        }
        if !matches!(
            self.font_style.as_str(),
            "Regular" | "Italic" | "Bold" | "Bold Italic"
        ) {
            self.font_style = default_font_style();
        }
        // A hand-edited margin beyond 20 inches is not a real page.
        self.page_setup.margin_left = self.page_setup.margin_left.min(2000);
        self.page_setup.margin_top = self.page_setup.margin_top.min(2000);
        self.page_setup.margin_right = self.page_setup.margin_right.min(2000);
        self.page_setup.margin_bottom = self.page_setup.margin_bottom.min(2000);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecentState {
    #[serde(default)]
    pub files: Vec<PathBuf>,
}

impl RecentState {
    pub fn push(&mut self, path: &Path, max: usize) {
        self.files.retain(|p| p != path);
        self.files.insert(0, path.to_path_buf());
        self.files.truncate(max.max(1));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TabSnap {
    pub path: Option<PathBuf>,
    pub snapshot_file: Option<String>,
    #[serde(default)]
    pub encoding: String,
    #[serde(default)]
    pub eol: String,
    #[serde(default)]
    pub cursor: usize,
    #[serde(default)]
    pub scroll_line: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowSnap {
    pub tabs: Vec<TabSnap>,
    #[serde(default)]
    pub active: usize,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub bounds: Option<[f32; 4]>,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub zoom: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionManifest {
    #[serde(default)]
    pub windows: Vec<WindowSnap>,
}

/// Resolve the config directory: explicit arg, then
/// `$SCINTILLA_CONFIG_DIR`, then `%APPDATA%\Scintilla`.
pub fn resolve_config_dir(arg: Option<PathBuf>) -> PathBuf {
    if let Some(p) = arg {
        return p;
    }
    if let Ok(v) = std::env::var("SCINTILLA_CONFIG_DIR")
        && !v.trim().is_empty()
    {
        return PathBuf::from(v);
    }
    if let Ok(appdata) = std::env::var("APPDATA")
        && !appdata.trim().is_empty()
    {
        return PathBuf::from(appdata).join("Scintilla");
    }
    PathBuf::from(".scintilla")
}

/// Lock a mutex, recovering the guard if a previous holder panicked
/// (poisoned). The shared-state mutexes in this app guard plain data
/// clones, so surviving a poisoned lock beats cascading panics through
/// every window.
pub fn lock_recovering<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Pause after the last change before the session cache is written.
pub const SNAPSHOT_IDLE: Duration = Duration::from_millis(600);
const SNAPSHOT_MAX_INTERVAL: Duration = Duration::from_secs(60);
const SNAPSHOT_BYTES_PER_SEC: u64 = 4 * 1024 * 1024;

/// Shortest time between two session writes holding `unsaved_bytes` of
/// text. Small sessions are written at every pause; a huge unsaved
/// document is spaced out so typing does not keep the disk busy.
pub fn snapshot_interval(unsaved_bytes: usize) -> Duration {
    let millis = (unsaved_bytes as u64).saturating_mul(1000) / SNAPSHOT_BYTES_PER_SEC;
    Duration::from_millis(millis).clamp(SNAPSHOT_IDLE, SNAPSHOT_MAX_INTERVAL)
}

#[derive(Clone)]
pub struct SessionStore {
    pub config_dir: PathBuf,
    /// Serialises session writes and remembers the text each slot file
    /// holds, so an unchanged document is not written again.
    written_slots: Arc<Mutex<HashMap<String, Rope>>>,
    next_save_generation: Arc<AtomicU64>,
    last_save_generation: Arc<AtomicU64>,
    recent_lock: Arc<Mutex<()>>,
    next_recent_generation: Arc<AtomicU64>,
    last_recent_generation: Arc<AtomicU64>,
}

impl SessionStore {
    pub fn new(config_dir: PathBuf) -> Self {
        Self {
            config_dir,
            written_slots: Arc::new(Mutex::new(HashMap::new())),
            next_save_generation: Arc::new(AtomicU64::new(0)),
            last_save_generation: Arc::new(AtomicU64::new(0)),
            recent_lock: Arc::new(Mutex::new(())),
            next_recent_generation: Arc::new(AtomicU64::new(0)),
            last_recent_generation: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    pub fn recent_path(&self) -> PathBuf {
        self.config_dir.join("recent.json")
    }

    pub fn session_dir(&self) -> PathBuf {
        self.config_dir.join("session")
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.session_dir().join("manifest.json")
    }

    pub fn ensure_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(self.session_dir())?;
        Ok(())
    }

    pub fn load_settings(&self) -> Settings {
        match fs::read_to_string(self.settings_path()) {
            Ok(text) => match serde_json::from_str::<Settings>(&text) {
                Ok(mut settings) => {
                    settings.sanitize();
                    settings
                }
                Err(_) => {
                    self.backup_corrupt_settings();
                    Settings::default()
                }
            },
            Err(_) => Settings::default(),
        }
    }

    /// Preserve a corrupt settings.json as settings.json.bak, once only
    /// (create_new loses the race silently), before defaults take over.
    fn backup_corrupt_settings(&self) {
        use std::io::Write;
        let path = self.settings_path();
        let bak = path.with_extension("json.bak");
        let Ok(mut out) = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&bak)
        else {
            return;
        };
        if let Ok(bytes) = fs::read(&path) {
            let _ = out.write_all(&bytes);
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        self.ensure_dirs()?;
        write_json_atomic(&self.settings_path(), settings)
    }

    pub fn load_recent(&self) -> RecentState {
        match fs::read_to_string(self.recent_path()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => RecentState::default(),
        }
    }

    pub fn save_recent(&self, recent: &RecentState) -> io::Result<()> {
        let generation = self.claim_recent_generation();
        self.save_recent_generation(generation, recent)
    }

    /// Claim a monotonically increasing generation for a recent-files
    /// snapshot. Background saves carry the generation they were built
    /// with, so a stale snapshot landing late cannot overwrite a newer
    /// list (same pattern as session saves).
    pub fn claim_recent_generation(&self) -> u64 {
        self.next_recent_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn save_recent_generation(&self, generation: u64, recent: &RecentState) -> io::Result<()> {
        let _guard = lock_recovering(&self.recent_lock);
        if generation < self.last_recent_generation.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.ensure_dirs()?;
        write_json_atomic(&self.recent_path(), recent)?;
        self.last_recent_generation
            .store(generation, Ordering::SeqCst);
        Ok(())
    }

    /// Persist a session snapshot. `buffers` are in the exact same order
    /// as the tabs in `manifest.windows[*].tabs` (flattened window by
    /// window); each buffer's text goes to `session/tab-<n>.txt`.
    /// Claim a monotonically increasing generation for a session
    /// snapshot. Background saves carry the generation they were built
    /// with, so a stale snapshot landing late cannot overwrite a newer
    /// manifest (see `save_session_generation`).
    pub fn claim_save_generation(&self) -> u64 {
        self.next_save_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn save_session(&self, manifest: &SessionManifest, buffers: &[Rope]) -> io::Result<()> {
        let generation = self.claim_save_generation();
        self.save_session_generation(generation, manifest, buffers)
    }

    pub fn save_session_generation(
        &self,
        generation: u64,
        manifest: &SessionManifest,
        buffers: &[Rope],
    ) -> io::Result<()> {
        let mut written = lock_recovering(&self.written_slots);
        if generation < self.last_save_generation.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.ensure_dirs()?;
        let mut current = HashMap::new();
        let mut idx = 0usize;
        for window in &manifest.windows {
            for tab in &window.tabs {
                if let Some(file) = &tab.snapshot_file
                    && let Some(text) = buffers.get(idx)
                {
                    let path = self.session_dir().join(file);
                    let unchanged = written
                        .remove(file)
                        .is_some_and(|last| last.is_instance(text) && path.exists());
                    if !unchanged {
                        write_atomic(&path, |out| {
                            codec::encode(out, text, Encoding::Utf8, LineEnding::Lf).map(drop)
                        })?;
                    }
                    current.insert(file.clone(), text.clone());
                }
                idx += 1;
            }
        }
        write_json_atomic(&self.manifest_path(), manifest)?;
        *written = current;
        self.last_save_generation
            .store(generation, Ordering::SeqCst);
        Ok(())
    }

    /// Load the manifest plus every snapshot text, in tab order.
    /// Returns None when no session was ever saved.
    pub fn load_session(&self) -> Option<(SessionManifest, Vec<Rope>)> {
        let text = fs::read_to_string(self.manifest_path()).ok()?;
        let manifest: SessionManifest = serde_json::from_str(&text).ok()?;
        let mut buffers = Vec::new();
        for window in &manifest.windows {
            for tab in &window.tabs {
                let content = tab
                    .snapshot_file
                    .as_ref()
                    .and_then(|f| {
                        let file = fs::File::open(self.session_dir().join(f)).ok()?;
                        codec::decode(file, Some(Encoding::Utf8)).ok()
                    })
                    .map_or_else(Rope::new, |decoded| decoded.text);
                buffers.push(content);
            }
        }
        Some((manifest, buffers))
    }

    pub fn clear_session(&self) -> io::Result<()> {
        lock_recovering(&self.written_slots).clear();
        let dir = self.session_dir();
        if dir.exists() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }
}

/// A single fresh untitled window manifest (session-restore OFF path).
pub fn fresh_manifest() -> SessionManifest {
    SessionManifest {
        windows: vec![WindowSnap {
            tabs: vec![TabSnap {
                path: None,
                snapshot_file: Some("tab-0.txt".to_owned()),
                encoding: Encoding::Utf8.label().to_owned(),
                eol: LineEnding::Crlf.label().to_owned(),
                cursor: 0,
                scroll_line: 0,
            }],
            active: 0,
            sidebar_collapsed: false,
            bounds: None,
            maximized: false,
            zoom: 1.0,
        }],
    }
}

pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let text = serde_json::to_string_pretty(value).map_err(io::Error::other)?;
    write_atomic_text(path, &text)
}

pub fn write_atomic_text(path: &Path, text: &str) -> io::Result<()> {
    write_atomic(path, |out| io::Write::write_all(out, text.as_bytes()))
}

fn write_atomic(
    path: &Path,
    write: impl FnOnce(&mut io::BufWriter<fs::File>) -> io::Result<()>,
) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // Unique temp name per write (same directory, so the rename stays
    // on one volume): concurrent writers can never truncate or rename
    // each other's temp file on Windows.
    static WRITE_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = WRITE_SEQ.fetch_add(1, Ordering::SeqCst);
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let tmp_name = format!(".{file_name}.{}.{seq}.tmp", std::process::id());
    let tmp = match path.parent() {
        Some(parent) => parent.join(tmp_name),
        None => PathBuf::from(tmp_name),
    };
    let result = (|| -> io::Result<()> {
        let mut out = io::BufWriter::new(fs::File::create(&tmp)?);
        write(&mut out)?;
        let file = out.into_inner().map_err(io::IntoInnerError::into_error)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scintilla-session-test-{}-{name}",
            std::process::id()
        ));
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
        fs::create_dir_all(&dir).expect("create temp config dir");
        dir
    }

    #[test]
    fn settings_load_clamps_font_and_zoom_to_ui_ranges() {
        let dir = temp_config("settings-clamp");
        let store = SessionStore::new(dir.clone());
        fs::write(
            store.settings_path(),
            r#"{"font_size":500.0,"zoom":99.0,"font_family":"","font_style":"Bogus"}"#,
        )
        .expect("seed settings");
        let loaded = store.load_settings();
        assert_eq!(loaded.font_size, 72.0);
        assert_eq!(loaded.zoom, 4.0);
        assert_eq!(loaded.font_family, "IBM Plex Mono");
        assert_eq!(loaded.font_style, "Regular");

        fs::write(store.settings_path(), r#"{"font_size":0.0,"zoom":0.0}"#)
            .expect("reseed settings");
        let loaded = store.load_settings();
        assert_eq!(loaded.font_size, 12.0);
        assert_eq!(loaded.zoom, 1.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_settings_backed_up_once_then_defaults() {
        let dir = temp_config("settings-corrupt");
        let store = SessionStore::new(dir.clone());
        fs::write(store.settings_path(), "{not json").expect("seed corrupt settings");
        assert_eq!(store.load_settings(), Settings::default());
        let bak = store.settings_path().with_extension("json.bak");
        assert_eq!(fs::read_to_string(&bak).expect("bak written"), "{not json");
        fs::write(store.settings_path(), "{still bad").expect("reseed corrupt settings");
        assert_eq!(store.load_settings(), Settings::default());
        assert_eq!(
            fs::read_to_string(&bak).expect("bak kept"),
            "{not json",
            "second corrupt load must not overwrite the first backup"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_roundtrip() {
        let dir = temp_config("settings");
        let store = SessionStore::new(dir.clone());
        let s = Settings {
            theme: ThemeKind::Oled,
            theme_style: ThemeStyle::Lagoon,
            word_wrap: false,
            font_size: 18.0,
            open_mode: OpenMode::NewWindow,
            default_encoding: Encoding::Utf16Be,
            default_eol: LineEnding::Lf,
            ..Default::default()
        };
        store.save_settings(&s).expect("save settings");
        let loaded = store.load_settings();
        assert_eq!(loaded, s);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn page_setup_defaults_are_backward_compatible() {
        let loaded: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("parse");
        assert_eq!(loaded.page_setup, PageSetupSettings::default());
        assert_eq!(loaded.page_setup.margin_left, 75);
        assert_eq!(loaded.page_setup.margin_top, 100);
        assert_eq!(loaded.page_setup.header, "&f");
        assert_eq!(loaded.page_setup.footer, "Page &p");
        assert!(!loaded.page_setup.landscape);

        let loaded: Settings =
            serde_json::from_str(r#"{"page_setup":{"margin_left":50,"landscape":true}}"#)
                .expect("parse");
        assert_eq!(loaded.page_setup.margin_left, 50);
        assert!(loaded.page_setup.landscape);
        // Missing keys inside the nested object keep their own defaults.
        assert_eq!(loaded.page_setup.margin_top, 100);
        assert_eq!(loaded.page_setup.header, "&f");
    }

    #[test]
    fn settings_with_legacy_oled_high_contrast_still_deserialize() {
        // Older settings files may carry the removed `oled_high_contrast`
        // key; serde must ignore it cleanly.
        let loaded: Settings =
            serde_json::from_str(r#"{"theme":"oled","oled_high_contrast":true}"#).expect("parse");
        assert_eq!(loaded.theme, ThemeKind::Oled);
        assert_eq!(loaded.font_size, 12.0);
        assert_eq!(Settings::default().font_size, 12.0);
    }

    #[test]
    fn settings_without_default_encoding_and_eol_deserialize_cleanly() {
        // Settings files written before the new-tab defaults existed
        // keep loading, with Notepad's UTF-8 + CRLF.
        let loaded: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("parse");
        assert_eq!(loaded.default_encoding, Encoding::Utf8);
        assert_eq!(loaded.default_eol, LineEnding::Crlf);
        assert_eq!(Settings::default().default_encoding, Encoding::Utf8);
        assert_eq!(Settings::default().default_eol, LineEnding::Crlf);

        let loaded: Settings =
            serde_json::from_str(r#"{"default_encoding":"UTF-16 LE","default_eol":"LF"}"#)
                .expect("parse");
        assert_eq!(loaded.default_encoding, Encoding::Utf16Le);
        assert_eq!(loaded.default_eol, LineEnding::Lf);
    }

    #[test]
    fn system_theme_deserializes_and_existing_modes_are_preserved() {
        for (json, expected) in [
            ("\"light\"", ThemeKind::Light),
            ("\"dark\"", ThemeKind::Dark),
            ("\"oled\"", ThemeKind::Oled),
            ("\"system\"", ThemeKind::System),
        ] {
            let loaded: Settings =
                serde_json::from_str(&format!(r#"{{"theme":{json}}}"#)).expect("parse");
            assert_eq!(loaded.theme, expected);
        }
    }

    #[test]
    fn settings_without_theme_style_and_legacy_app_icon_deserialize_cleanly() {
        // Fresh defaults are System palette + System theme.
        assert_eq!(Settings::default().theme_style, ThemeStyle::System);
        assert_eq!(Settings::default().theme, ThemeKind::System);

        // Files written without `theme_style` default to System; legacy `"default"`
        // deserializes to `Scintilla`; deprecated `app_icon` is ignored cleanly.
        let loaded: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("parse");
        assert_eq!(loaded.theme, ThemeKind::Dark);
        assert_eq!(loaded.theme_style, ThemeStyle::System);
        let legacy: Settings = serde_json::from_str(r#"{"theme_style":"default"}"#).expect("parse");
        assert_eq!(legacy.theme_style, ThemeStyle::Scintilla);
        let loaded: Settings =
            serde_json::from_str(r#"{"theme_style":"lagoon","app_icon":"dark"}"#).expect("parse");
        assert_eq!(loaded.theme_style, ThemeStyle::Lagoon);
    }

    #[test]
    fn font_size_pt_converts_to_px_like_windows_notepad() {
        // 1 pt = 4/3 px; zoom is a factor (1.0 = 100%).
        assert!((font_size_px(12.0, 1.0) - 16.0).abs() < 0.001);
        assert!((font_size_px(12.0, 1.5) - 24.0).abs() < 0.001);
        assert!((font_size_px(10.0, 1.0) - 40.0 / 3.0).abs() < 0.001);
        assert!((font_size_px(12.0, 0.5) - 8.0).abs() < 0.001);
    }

    #[test]
    fn atomic_writes_use_unique_tmp_and_leave_none_behind() {
        let dir = temp_config("atomic-unique");
        let path = dir.join("settings.json");
        write_atomic_text(&path, "first").expect("first write");
        write_atomic_text(&path, "second").expect("second write");
        assert_eq!(fs::read_to_string(&path).expect("read back"), "second");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_push_dedupes_and_caps() {
        let mut r = RecentState::default();
        r.push(Path::new("a.txt"), 2);
        r.push(Path::new("b.txt"), 2);
        r.push(Path::new("a.txt"), 2);
        assert_eq!(r.files.len(), 2);
        assert_eq!(r.files[0], Path::new("a.txt"));
    }

    #[test]
    fn lock_recovering_survives_poison() {
        let mutex = Arc::new(Mutex::new(1));
        let held = Arc::clone(&mutex);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = held.lock().unwrap();
            panic!("poison the lock");
        }));
        assert_eq!(*lock_recovering(&mutex), 1);
    }

    #[test]
    fn stale_recent_generation_cannot_overwrite_newer() {
        let dir = temp_config("recent-generation");
        let store = SessionStore::new(dir.clone());
        let older = store.claim_recent_generation();
        let newer = store.claim_recent_generation();
        assert!(newer > older);
        let newer_state = RecentState {
            files: vec![PathBuf::from("new.txt")],
        };
        let older_state = RecentState {
            files: vec![PathBuf::from("old.txt")],
        };
        store
            .save_recent_generation(newer, &newer_state)
            .expect("save newer");
        store
            .save_recent_generation(older, &older_state)
            .expect("stale save is skipped, not an error");
        assert_eq!(store.load_recent().files, newer_state.files);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_tab_without_snapshot_file_ignores_stale_slot() {
        let dir = temp_config("stale-slot");
        let store = SessionStore::new(dir.clone());
        store.ensure_dirs().expect("dirs");
        // Leftover slot from an earlier session whose tab sat at index 0.
        let stale = store.session_dir().join("tab-0.txt");
        fs::write(&stale, "stale").expect("seed stale slot");
        let manifest = SessionManifest {
            windows: vec![WindowSnap {
                tabs: vec![TabSnap {
                    path: Some(dir.join("real.txt")),
                    snapshot_file: None,
                    encoding: "UTF-8".to_owned(),
                    eol: "CRLF".to_owned(),
                    cursor: 0,
                    scroll_line: 0,
                }],
                active: 0,
                sidebar_collapsed: false,
                bounds: None,
                maximized: false,
                zoom: 1.0,
            }],
        };
        store
            .save_session(&manifest, &[Rope::new()])
            .expect("save session");
        let (loaded_manifest, buffers) = store.load_session().expect("load session");
        assert_eq!(loaded_manifest.windows[0].tabs[0].snapshot_file, None);
        assert_eq!(
            buffers,
            vec![Rope::new()],
            "placeholder, never the stale slot text"
        );
        assert_eq!(
            fs::read_to_string(&stale).expect("stale slot untouched"),
            "stale"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_roundtrip_preserves_dirty_and_untitled_without_touching_disk() {
        let dir = temp_config("session");
        let store = SessionStore::new(dir.clone());

        // A real user file on disk, never to be mutated by session saves.
        let user_file = dir.join("real.txt");
        fs::write(&user_file, "on disk").expect("seed user file");

        let manifest = SessionManifest {
            windows: vec![WindowSnap {
                tabs: vec![
                    TabSnap {
                        path: Some(user_file.clone()),
                        snapshot_file: Some("tab-0.txt".to_owned()),
                        encoding: "UTF-8".into(),
                        eol: "CRLF".into(),
                        cursor: 5,
                        scroll_line: 0,
                    },
                    TabSnap {
                        path: None,
                        snapshot_file: Some("tab-1.txt".to_owned()),
                        encoding: "UTF-8".into(),
                        eol: "CRLF".into(),
                        cursor: 3,
                        scroll_line: 0,
                    },
                ],
                active: 1,
                sidebar_collapsed: true,
                bounds: Some([10.0, 20.0, 900.0, 600.0]),
                maximized: false,
                zoom: 1.25,
            }],
        };
        let buffers = vec![Rope::from("dirty edit"), Rope::from("scratch work")];
        store
            .save_session(&manifest, &buffers)
            .expect("save session");

        assert_eq!(
            fs::read_to_string(&user_file).expect("user file"),
            "on disk"
        );

        let (loaded_manifest, loaded_buffers) = store.load_session().expect("load session");
        assert_eq!(loaded_manifest.windows.len(), 1);
        assert_eq!(loaded_manifest.windows[0].active, 1);
        assert!(loaded_manifest.windows[0].sidebar_collapsed);
        assert_eq!(loaded_buffers, buffers);

        // No stray .tmp files left behind.
        assert!(!dir.join("session/manifest.json.tmp").exists());
        assert!(!dir.join("session/tab-0.txt.tmp").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unchanged_slots_are_not_rewritten() {
        let dir = temp_config("slot-skip");
        let store = SessionStore::new(dir.clone());
        let manifest = fresh_manifest();
        let slot = store.session_dir().join("tab-0.txt");
        let mut text = Rope::from("draft");
        let save = |text: &Rope| {
            store
                .save_session(&manifest, std::slice::from_ref(text))
                .expect("save")
        };
        save(&text);
        // Marks the file, so a rewrite is visible.
        fs::write(&slot, "marker").expect("mark slot");
        save(&text.clone());
        assert_eq!(fs::read_to_string(&slot).expect("slot"), "marker");
        text.insert(5, "!");
        save(&text);
        assert_eq!(fs::read_to_string(&slot).expect("slot"), "draft!");
        // A slot that vanished is written again even when unchanged.
        fs::remove_file(&slot).expect("drop slot");
        save(&text);
        assert_eq!(fs::read_to_string(&slot).expect("slot"), "draft!");
        store.clear_session().expect("clear");
        save(&text);
        assert_eq!(fs::read_to_string(&slot).expect("slot"), "draft!");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_interval_grows_with_unsaved_text_up_to_a_minute() {
        assert_eq!(snapshot_interval(0), SNAPSHOT_IDLE);
        assert_eq!(snapshot_interval(1024 * 1024), SNAPSHOT_IDLE);
        assert_eq!(snapshot_interval(40 * 1024 * 1024), Duration::from_secs(10));
        assert_eq!(snapshot_interval(usize::MAX), SNAPSHOT_MAX_INTERVAL);
    }

    #[test]
    fn fresh_manifest_is_single_untitled() {
        let m = fresh_manifest();
        assert_eq!(m.windows.len(), 1);
        assert_eq!(m.windows[0].tabs.len(), 1);
        assert!(m.windows[0].tabs[0].path.is_none());
    }
}
