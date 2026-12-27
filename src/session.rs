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

/// How broadly hover tooltips are shown across the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TooltipMode {
    /// Essential hints: icon-only buttons, disabled explanations, and truncated tabs.
    #[default]
    Standard,
    /// Show tooltips on every surface, including menus, status items, and resize handles.
    Detailed,
    /// Suppress all hover tooltips.
    Off,
}

impl TooltipMode {
    pub const fn all() -> [Self; 3] {
        [Self::Standard, Self::Detailed, Self::Off]
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Detailed => "Detailed",
            Self::Off => "Off",
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Standard => {
                "Shows hints on icon-only buttons, disabled options, and truncated tabs."
            }
            Self::Detailed => {
                "Shows tooltips across all controls, menus, status-bar items, and resize handles."
            }
            Self::Off => "Disables all hover tooltips across the app.",
        }
    }

    pub const fn shows_standard(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub const fn shows_detailed(self) -> bool {
        matches!(self, Self::Detailed)
    }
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
    /// Hover tooltip verbosity across the UI.
    #[serde(default)]
    pub tooltips: TooltipMode,
    #[serde(default = "default_zoom")]
    pub zoom: f32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// Width of the left sidebar panel in logical pixels.
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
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

pub const DEFAULT_SIDEBAR_WIDTH: f32 = 268.0;
pub const SIDEBAR_WIDTH_MIN: f32 = 180.0;
pub const SIDEBAR_WIDTH_MAX: f32 = 480.0;
pub const FONT_SIZE_MIN: f32 = 6.0;
pub const FONT_SIZE_MAX: f32 = 72.0;

fn default_sidebar_width() -> f32 {
    DEFAULT_SIDEBAR_WIDTH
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
            tooltips: TooltipMode::Standard,
            zoom: default_zoom(),
            sidebar_collapsed: false,
            sidebar_width: default_sidebar_width(),
            top_tab_bar: true,
            recent_enabled: true,
            default_encoding: default_encoding(),
            default_eol: default_eol(),
            page_setup: PageSetupSettings::default(),
        }
    }
}

impl Settings {
    pub fn is_proofing_default(&self) -> bool {
        let d = Self::default();
        self.spellcheck == d.spellcheck
            && self.autocorrect == d.autocorrect
            && self.spell_language == d.spell_language
            && self.spell_ignore_urls_paths == d.spell_ignore_urls_paths
            && self.spell_ignore_code_tokens == d.spell_ignore_code_tokens
            && self.spell_ignore_all_caps == d.spell_ignore_all_caps
            && self.spell_check_repeated_words == d.spell_check_repeated_words
            && self.spell_check_double_caps == d.spell_check_double_caps
            && self.spell_check_sentence_caps == d.spell_check_sentence_caps
            && self.spell_check_spacing == d.spell_check_spacing
            && self.spell_skip_code_files == d.spell_skip_code_files
            && self.autocorrect_double_caps == d.autocorrect_double_caps
            && self.autocorrect_sentence_caps == d.autocorrect_sentence_caps
            && self.autocorrect_repeated_words == d.autocorrect_repeated_words
    }

    pub fn reset_proofing(&mut self) {
        let d = Self::default();
        self.spellcheck = d.spellcheck;
        self.autocorrect = d.autocorrect;
        self.spell_language = d.spell_language;
        self.spell_ignore_urls_paths = d.spell_ignore_urls_paths;
        self.spell_ignore_code_tokens = d.spell_ignore_code_tokens;
        self.spell_ignore_all_caps = d.spell_ignore_all_caps;
        self.spell_check_repeated_words = d.spell_check_repeated_words;
        self.spell_check_double_caps = d.spell_check_double_caps;
        self.spell_check_sentence_caps = d.spell_check_sentence_caps;
        self.spell_check_spacing = d.spell_check_spacing;
        self.spell_skip_code_files = d.spell_skip_code_files;
        self.autocorrect_double_caps = d.autocorrect_double_caps;
        self.autocorrect_sentence_caps = d.autocorrect_sentence_caps;
        self.autocorrect_repeated_words = d.autocorrect_repeated_words;
    }

    pub fn is_session_default(&self) -> bool {
        let d = Self::default();
        self.remember_session == d.remember_session && self.recent_enabled == d.recent_enabled
    }

    pub fn reset_session(&mut self) {
        let d = Self::default();
        self.remember_session = d.remember_session;
        self.recent_enabled = d.recent_enabled;
    }

    pub fn is_opening_default(&self) -> bool {
        self.open_mode == Self::default().open_mode
    }

    pub fn reset_opening(&mut self) {
        self.open_mode = Self::default().open_mode;
    }

    pub fn is_new_tab_default(&self) -> bool {
        let d = Self::default();
        self.default_encoding == d.default_encoding && self.default_eol == d.default_eol
    }

    pub fn reset_new_tab(&mut self) {
        let d = Self::default();
        self.default_encoding = d.default_encoding;
        self.default_eol = d.default_eol;
    }

    pub fn is_editing_default(&self) -> bool {
        let d = Self::default();
        self.word_wrap == d.word_wrap
            && self.line_numbers == d.line_numbers
            && self.highlight_current_line == d.highlight_current_line
    }

    pub fn reset_editing(&mut self) {
        let d = Self::default();
        self.word_wrap = d.word_wrap;
        self.line_numbers = d.line_numbers;
        self.highlight_current_line = d.highlight_current_line;
    }

    pub fn is_layout_default(&self) -> bool {
        let d = Self::default();
        self.top_tab_bar == d.top_tab_bar
            && self.sidebar_collapsed == d.sidebar_collapsed
            && (self.sidebar_width - d.sidebar_width).abs() < 0.01
    }

    pub fn reset_layout(&mut self) {
        let d = Self::default();
        self.top_tab_bar = d.top_tab_bar;
        self.sidebar_collapsed = d.sidebar_collapsed;
        self.sidebar_width = d.sidebar_width;
    }

    pub fn is_font_default(&self) -> bool {
        let d = Self::default();
        self.font_family == d.font_family
            && self.font_style == d.font_style
            && (self.font_size - d.font_size).abs() < 0.01
    }

    pub fn reset_font(&mut self) {
        let d = Self::default();
        self.font_family = d.font_family;
        self.font_style = d.font_style;
        self.font_size = d.font_size;
    }

    pub fn is_appearance_default(&self) -> bool {
        let d = Self::default();
        self.theme_style == d.theme_style
            && self.theme == d.theme
            && self.tooltips == d.tooltips
            && self.status_bar == d.status_bar
    }

    pub fn reset_appearance(&mut self) {
        let d = Self::default();
        self.theme_style = d.theme_style;
        self.theme = d.theme;
        self.tooltips = d.tooltips;
        self.status_bar = d.status_bar;
    }

    pub fn is_all_default(&self) -> bool {
        *self == Self::default()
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
            self.font_size = self.font_size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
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
/// Upper bound on how long continuous edits can defer a background snapshot.
pub const SNAPSHOT_MAX_IDLE_WAIT: Duration = Duration::from_secs(5);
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
    /// Uncopied protected slot names that failed to flush to
    /// `protected-slots.json`. Kept in memory so no save can prune or orphan
    /// them until `protected-slots.json` lands durably on disk.
    pending_protected: Arc<Mutex<std::collections::BTreeSet<String>>>,
    next_save_generation: Arc<AtomicU64>,
    last_save_generation: Arc<AtomicU64>,
    recent_lock: Arc<Mutex<()>>,
    next_recent_generation: Arc<AtomicU64>,
    last_recent_generation: Arc<AtomicU64>,
}

/// Outcome of loading the persisted session at startup.
pub enum SessionLoadResult {
    /// `manifest.json` does not exist (clean start).
    Empty,
    /// Manifest parsed; `warning` is `Some` when one or more referenced
    /// snapshot slots could not be read/decoded (a backup copy of `session/`
    /// was saved before returning so later snapshots cannot prune lost text).
    Loaded {
        manifest: SessionManifest,
        slots: Vec<Option<Rope>>,
        warning: Option<String>,
    },
    /// `manifest.json` existed but failed to read or parse after brief retry;
    /// `session/` was backed up before returning.
    Failed { warning: String },
}

fn retry_io<T>(
    attempts: usize,
    delay: Duration,
    mut op: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let tries = attempts.max(1);
    let mut last_err = None;
    for attempt in 0..tries {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(e),
            Err(e) => {
                last_err = Some(e);
                if attempt + 1 < tries {
                    std::thread::sleep(delay);
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::other("retry failed")))
}

impl SessionStore {
    pub fn new(config_dir: PathBuf) -> Self {
        Self {
            config_dir,
            written_slots: Arc::new(Mutex::new(HashMap::new())),
            pending_protected: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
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
        self.save_session_generation_inner(generation, manifest, buffers, false)
    }

    fn save_session_generation_inner(
        &self,
        generation: u64,
        manifest: &SessionManifest,
        buffers: &[Rope],
        fail_manifest_for_test: bool,
    ) -> io::Result<()> {
        use std::collections::HashSet;
        let mut written = lock_recovering(&self.written_slots);
        if generation < self.last_save_generation.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.ensure_dirs()?;

        // Record every slot file referenced by the current on-disk manifest and
        // any uncopied protected slots so we never overwrite or prune them.
        // If `pending_protected` failed to flush to `protected-slots.json`,
        // refuse to overwrite `manifest.json` (which is the only durable pointer
        // keeping those uncopied slots alive across a crash) and skip pruning.
        // If `protected-slots.json` already exists on disk but cannot be read,
        // still persist the new manifest/slots, skip ALL pruning for this save,
        // and surface the read error to the caller.
        let has_pending_protected = !lock_recovering(&self.pending_protected).is_empty();
        let (protected, protected_err) = match self.flush_pending_protected() {
            Ok(set) => (set, None),
            Err(err) if has_pending_protected => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("could not write protected-slots.json (skipped cleanup): {err}"),
                ));
            }
            Err(err) => (
                std::collections::BTreeSet::new(),
                Some(io::Error::new(
                    err.kind(),
                    format!("could not read protected-slots.json (skipped cleanup): {err}"),
                )),
            ),
        };
        let live_old_files: HashSet<String> = fs::read_to_string(self.manifest_path())
            .ok()
            .and_then(|t| serde_json::from_str::<SessionManifest>(&t).ok())
            .map(|m| {
                m.windows
                    .into_iter()
                    .flat_map(|w| w.tabs.into_iter())
                    .filter_map(|t| t.snapshot_file)
                    .collect()
            })
            .unwrap_or_default();

        let mut final_manifest = manifest.clone();
        let mut current: HashMap<String, Rope> = HashMap::new();
        let mut newly_written: Vec<String> = Vec::new();
        let mut idx = 0usize;
        for window in &mut final_manifest.windows {
            for tab in &mut window.tabs {
                if tab.snapshot_file.is_some()
                    && let Some(text) = buffers.get(idx)
                {
                    // Reuse an already-written slot only when it holds the exact
                    // same Rope instance and the file still exists on disk.
                    let reused = written
                        .iter()
                        .find(|(name, last)| {
                            !current.contains_key(name.as_str())
                                && last.is_instance(text)
                                && self.session_dir().join(name).exists()
                        })
                        .map(|(name, _)| name.clone());
                    let chosen = if let Some(existing) = reused {
                        existing
                    } else {
                        let fresh =
                            self.next_unique_slot_name(&live_old_files, &protected, &current);
                        let path = self.session_dir().join(&fresh);
                        if let Err(err) = write_atomic(&path, |out| {
                            codec::encode(out, text, Encoding::Utf8, LineEnding::Lf).map(drop)
                        }) {
                            for orphan in &newly_written {
                                let _ = fs::remove_file(self.session_dir().join(orphan));
                            }
                            return Err(err);
                        }
                        newly_written.push(fresh.clone());
                        fresh
                    };
                    tab.snapshot_file = Some(chosen.clone());
                    current.insert(chosen, text.clone());
                }
                idx += 1;
            }
        }

        if fail_manifest_for_test {
            for orphan in &newly_written {
                let _ = fs::remove_file(self.session_dir().join(orphan));
            }
            return Err(io::Error::other("simulated manifest write failure"));
        }

        if let Err(err) = write_json_atomic(&self.manifest_path(), &final_manifest) {
            for orphan in &newly_written {
                let _ = fs::remove_file(self.session_dir().join(orphan));
            }
            return Err(err);
        }

        // Manifest landed atomically: now prune previously referenced or old
        // CoW slot files that are no longer referenced, NEVER touching files
        // listed in `protected-slots.json` — and skipping ALL pruning if
        // `protected-slots.json` could not be read.
        if protected_err.is_none() {
            let dir = self.session_dir();
            for old_file in &live_old_files {
                if !current.contains_key(old_file) && !protected.contains(old_file) {
                    let _ = fs::remove_file(dir.join(old_file));
                }
            }
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with("slot-")
                        && name.ends_with(".txt")
                        && !current.contains_key(&name)
                        && !protected.contains(&name)
                    {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
        }

        *written = current;
        self.last_save_generation
            .store(generation, Ordering::SeqCst);
        if let Some(err) = protected_err {
            return Err(err);
        }
        Ok(())
    }

    fn next_unique_slot_name(
        &self,
        live_old_files: &std::collections::HashSet<String>,
        protected: &std::collections::BTreeSet<String>,
        current: &HashMap<String, Rope>,
    ) -> String {
        static SLOT_SEQ: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let epoch_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        loop {
            let seq = SLOT_SEQ.fetch_add(1, Ordering::SeqCst);
            let name = format!("slot-{pid}-{epoch_ms}-{seq}.txt");
            if !live_old_files.contains(&name)
                && !protected.contains(&name)
                && !current.contains_key(&name)
                && !self.session_dir().join(&name).exists()
            {
                return name;
            }
        }
    }

    fn protected_slots_path(&self) -> PathBuf {
        self.session_dir().join("protected-slots.json")
    }

    fn load_protected_slots(&self) -> io::Result<std::collections::BTreeSet<String>> {
        match fs::read_to_string(self.protected_slots_path()) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(std::collections::BTreeSet::new()),
            Err(e) => Err(e),
        }
    }

    fn save_protected_slots(&self, slots: &std::collections::BTreeSet<String>) -> io::Result<()> {
        let path = self.protected_slots_path();
        if slots.is_empty() {
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        } else {
            write_json_atomic(&path, slots)
        }
    }

    /// Load `protected-slots.json` and flush any in-memory pending entries
    /// whose previous write failed. Fails without clearing `pending_protected`
    /// if reading or writing `protected-slots.json` fails.
    fn flush_pending_protected(&self) -> io::Result<std::collections::BTreeSet<String>> {
        let mut on_disk = self.load_protected_slots()?;
        let pending_snapshot: Vec<String> = lock_recovering(&self.pending_protected)
            .iter()
            .cloned()
            .collect();
        if pending_snapshot.is_empty() {
            return Ok(on_disk);
        }
        for name in &pending_snapshot {
            on_disk.insert(name.clone());
        }
        self.save_protected_slots(&on_disk)?;
        lock_recovering(&self.pending_protected).clear();
        Ok(on_disk)
    }

    fn record_protected_slots(&self, names: &[String]) -> io::Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        {
            let mut pending = lock_recovering(&self.pending_protected);
            for name in names {
                pending.insert(name.clone());
            }
        }
        self.flush_pending_protected().map(drop)
    }

    fn unprotect_slots(&self, names: &[String]) -> io::Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        {
            let mut pending = lock_recovering(&self.pending_protected);
            for name in names {
                pending.remove(name);
            }
        }
        let mut protected = self.load_protected_slots()?;
        let mut changed = false;
        for name in names {
            if protected.remove(name) {
                changed = true;
            }
        }
        if changed {
            self.save_protected_slots(&protected)?;
        }
        Ok(())
    }

    /// Retry backing up any previously uncopied protected slots once their
    /// lock clears; remove a filename from `protected-slots.json` only after
    /// `fs::copy` succeeds (or the file is no longer on disk).
    fn try_backup_protected_slots(&self) -> Option<String> {
        let protected = match self.flush_pending_protected() {
            Ok(set) => set,
            Err(e) => {
                return Some(format!(
                    "Could not read protected session list ({e}); old snapshots were kept."
                ));
            }
        };
        if protected.is_empty() {
            return None;
        }
        let dir = self.session_dir();
        let backup_dir = self.create_unique_backup_dir("recovered")?;
        let mut remaining = std::collections::BTreeSet::new();
        let mut copied_any = false;
        for name in protected {
            let src = dir.join(&name);
            if !src.exists() {
                continue;
            }
            match fs::copy(&src, backup_dir.join(&name)) {
                Ok(_) => copied_any = true,
                Err(_) => {
                    remaining.insert(name);
                }
            }
        }
        if !copied_any {
            let _ = fs::remove_dir(&backup_dir);
        }
        if let Err(e) = self.save_protected_slots(&remaining) {
            let mut pending = lock_recovering(&self.pending_protected);
            for name in remaining {
                pending.insert(name);
            }
            return Some(format!(
                "Could not update protected session list ({e}); cleanup paused."
            ));
        }
        None
    }

    fn create_unique_backup_dir(&self, prefix: &str) -> Option<PathBuf> {
        static BACKUP_SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = self.session_dir();
        if !dir.exists() {
            return None;
        }
        let epoch_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        for attempt in 0..8u64 {
            let candidate = if attempt == 0 {
                dir.join(format!("{prefix}-{epoch_ms}"))
            } else {
                let seq = BACKUP_SEQ.fetch_add(1, Ordering::SeqCst);
                dir.join(format!("{prefix}-{epoch_ms}-{seq}"))
            };
            match fs::create_dir(&candidate) {
                Ok(()) => return Some(candidate),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => return None,
            }
        }
        None
    }

    /// Back up `manifest.json` and any existing `.txt` slot files in `session/`
    /// into a dedicated `<prefix>-<ts>` folder. Any file that exists on disk
    /// (or is in `failed_files`) and cannot be copied is recorded in
    /// `protected-slots.json` so future saves never prune it until copied or
    /// restored.
    fn backup_session_dir(&self, prefix: &str, failed_files: &[String]) -> BackupOutcome {
        use std::collections::BTreeSet;
        let dir = self.session_dir();
        if !dir.exists() {
            return BackupOutcome {
                dir: None,
                uncopied: Vec::new(),
                list_error: None,
            };
        }
        let mut targets: BTreeSet<String> = BTreeSet::new();
        let manifest_path = self.manifest_path();
        if manifest_path.is_file() {
            targets.insert("manifest.json".to_owned());
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("txt") {
                    targets.insert(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
        for name in failed_files {
            if dir.join(name).is_file() {
                targets.insert(name.clone());
            }
        }

        let Some(backup_dir) = self.create_unique_backup_dir(prefix) else {
            let uncopied: Vec<String> = targets.into_iter().collect();
            let list_error = self
                .record_protected_slots(&uncopied)
                .err()
                .map(|e| e.to_string());
            return BackupOutcome {
                dir: None,
                uncopied,
                list_error,
            };
        };

        let mut uncopied = Vec::new();
        let mut copied = Vec::new();
        for name in targets {
            let src = dir.join(&name);
            match fs::copy(&src, backup_dir.join(&name)) {
                Ok(_) => copied.push(name),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => uncopied.push(name),
            }
        }
        let mut list_error = None;
        if !copied.is_empty()
            && let Err(e) = self.unprotect_slots(&copied)
        {
            list_error = Some(e.to_string());
        }
        if !uncopied.is_empty()
            && let Err(e) = self.record_protected_slots(&uncopied)
        {
            list_error = Some(e.to_string());
        }
        if copied.is_empty() {
            let _ = fs::remove_dir(&backup_dir);
            return BackupOutcome {
                dir: None,
                uncopied,
                list_error,
            };
        }
        BackupOutcome {
            dir: Some(backup_dir),
            uncopied,
            list_error,
        }
    }

    fn format_backup_suffix(&self, outcome: &BackupOutcome) -> String {
        if let Some(err) = &outcome.list_error {
            format!(
                " Could not update protected-slots.json ({err}); cleanup paused and originals were kept in {}.",
                self.session_dir().display()
            )
        } else if outcome.uncopied.is_empty()
            && let Some(dir) = &outcome.dir
        {
            format!(" Backed up to {}.", dir.display())
        } else if !outcome.uncopied.is_empty() {
            format!(
                " Locked session files could not be copied; originals were kept in {}.",
                self.session_dir().display()
            )
        } else {
            String::new()
        }
    }

    /// Load the manifest plus each tab's restored snapshot slot with retry and
    /// backup protection:
    /// - Only `ErrorKind::NotFound` on `manifest.json` is treated as "no session".
    /// - Any other read/parse failure on `manifest.json`, or any read/decode
    ///   failure on a referenced slot, retries briefly, copies `session/` to a
    ///   backup folder before any future save can prune it, and returns a
    ///   user-facing warning for the startup banner.
    /// - Any slot that fails to copy during backup is persisted in
    ///   `protected-slots.json` and never pruned until copied or restored.
    pub fn load_session_checked(&self) -> SessionLoadResult {
        let manifest_path = self.manifest_path();
        let text = match retry_io(3, Duration::from_millis(25), || {
            fs::read_to_string(&manifest_path)
        }) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some(warning) = self.try_backup_protected_slots() {
                    return SessionLoadResult::Failed { warning };
                }
                return SessionLoadResult::Empty;
            }
            Err(e) => {
                let backup = self.backup_session_dir("corrupt", &["manifest.json".to_owned()]);
                let suffix = self.format_backup_suffix(&backup);
                return SessionLoadResult::Failed {
                    warning: format!("Could not read saved session ({e}).{suffix}"),
                };
            }
        };
        let manifest: SessionManifest = match serde_json::from_str(&text) {
            Ok(m) => m,
            Err(e) => {
                let backup = self.backup_session_dir("corrupt", &["manifest.json".to_owned()]);
                let suffix = self.format_backup_suffix(&backup);
                return SessionLoadResult::Failed {
                    warning: format!("Saved session manifest was unreadable ({e}).{suffix}"),
                };
            }
        };
        let mut buffers = Vec::new();
        let mut failed_slot_names: Vec<String> = Vec::new();
        let mut restored_slot_names: Vec<String> = Vec::new();
        for window in &manifest.windows {
            for tab in &window.tabs {
                let content = match tab.snapshot_file.as_ref() {
                    None => None,
                    Some(f) => {
                        let slot_path = self.session_dir().join(f);
                        match retry_io(3, Duration::from_millis(25), || {
                            let file = fs::File::open(&slot_path)?;
                            codec::decode(file, Some(Encoding::Utf8))
                        }) {
                            Ok(decoded) => {
                                restored_slot_names.push(f.clone());
                                Some(decoded.text)
                            }
                            Err(_) => {
                                failed_slot_names.push(f.clone());
                                None
                            }
                        }
                    }
                };
                buffers.push(content);
            }
        }
        let mut list_warning = None;
        if !restored_slot_names.is_empty()
            && let Err(e) = self.unprotect_slots(&restored_slot_names)
        {
            list_warning = Some(format!(
                "Could not update protected session list ({e}); cleanup paused."
            ));
        }
        let warning = if !failed_slot_names.is_empty() {
            let backup = self.backup_session_dir("partial", &failed_slot_names);
            let suffix = self.format_backup_suffix(&backup);
            let noun = if failed_slot_names.len() == 1 {
                "1 unsaved tab snapshot"
            } else {
                "some unsaved tab snapshots"
            };
            Some(format!("Could not restore {noun}.{suffix}"))
        } else {
            self.try_backup_protected_slots().or(list_warning)
        };
        SessionLoadResult::Loaded {
            manifest,
            slots: buffers,
            warning,
        }
    }

    /// Load the manifest plus each tab's restored snapshot slot:
    /// - `Some(rope)` when `tab.snapshot_file` is `Some` and the slot file
    ///   was read cleanly (including an intentionally empty 0-byte snapshot).
    /// - `None` when `tab.snapshot_file` is `None` (clean file-backed tab)
    ///   or when the referenced slot file is missing/unreadable.
    pub fn load_session_slots(&self) -> Option<(SessionManifest, Vec<Option<Rope>>)> {
        match self.load_session_checked() {
            SessionLoadResult::Loaded {
                manifest, slots, ..
            } => Some((manifest, slots)),
            SessionLoadResult::Empty | SessionLoadResult::Failed { .. } => None,
        }
    }

    /// Load the manifest plus every snapshot text, in tab order.
    /// Returns None when no session was ever saved.
    pub fn load_session(&self) -> Option<(SessionManifest, Vec<Rope>)> {
        let (manifest, slots) = self.load_session_slots()?;
        let buffers = slots.into_iter().map(|s| s.unwrap_or_default()).collect();
        Some((manifest, buffers))
    }

    pub fn clear_session(&self) -> io::Result<()> {
        let mut written = lock_recovering(&self.written_slots);
        let generation = self.claim_save_generation();
        self.last_save_generation
            .store(generation, Ordering::SeqCst);
        written.clear();
        let has_pending_protected = !lock_recovering(&self.pending_protected).is_empty();
        let (protected, protected_err) = match self.flush_pending_protected() {
            Ok(set) => (set, None),
            Err(err) if has_pending_protected => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("could not write protected-slots.json (skipped cleanup): {err}"),
                ));
            }
            Err(err) => (
                std::collections::BTreeSet::new(),
                Some(io::Error::new(
                    err.kind(),
                    format!("could not read protected-slots.json (skipped cleanup): {err}"),
                )),
            ),
        };
        // Delete manifest.json first so a crash partway through cannot leave
        // a manifest pointing at deleted slot files.
        let manifest_path = self.manifest_path();
        if !protected.contains("manifest.json")
            && let Err(err) = fs::remove_file(&manifest_path)
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(err);
        }
        if let Some(err) = protected_err {
            return Err(err);
        }
        let dir = self.session_dir();
        if dir.exists() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_file() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name == "protected-slots.json" || protected.contains(&name) {
                        continue;
                    }
                    let _ = fs::remove_file(path);
                }
            }
        }
        Ok(())
    }
}

struct BackupOutcome {
    dir: Option<PathBuf>,
    uncopied: Vec<String>,
    list_error: Option<String>,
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
        let mut text = Rope::from("draft");
        let save = |text: &Rope| {
            store
                .save_session(&manifest, std::slice::from_ref(text))
                .expect("save")
        };
        save(&text);
        let first_name = store.load_session().expect("load").0.windows[0].tabs[0]
            .snapshot_file
            .clone()
            .expect("slot name");
        let first_slot = store.session_dir().join(&first_name);
        // Mark the file so a rewrite is visible.
        fs::write(&first_slot, "marker").expect("mark slot");
        save(&text.clone());
        assert_eq!(fs::read_to_string(&first_slot).expect("slot"), "marker");
        // Mutating the text writes a brand-new CoW slot and prunes the old one.
        text.insert(5, "!");
        save(&text);
        let (m2, b2) = store.load_session().expect("load2");
        assert_eq!(b2, vec![Rope::from("draft!")]);
        let second_name = m2.windows[0].tabs[0].snapshot_file.clone().expect("slot2");
        assert_ne!(second_name, first_name);
        assert!(!first_slot.exists(), "old unreferenced slot pruned");
        // A slot that vanished is written again even when unchanged.
        fs::remove_file(store.session_dir().join(&second_name)).expect("drop slot");
        save(&text);
        assert_eq!(
            store.load_session().expect("load3").1,
            vec![Rope::from("draft!")]
        );
        store.clear_session().expect("clear");
        save(&text);
        assert_eq!(
            store.load_session().expect("load4").1,
            vec![Rope::from("draft!")]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_manifest_write_after_tab_reorder_never_corrupts_previous_slots() {
        let dir = temp_config("cow-reorder-crash");
        let store = SessionStore::new(dir.clone());
        let file_a = dir.join("a.txt");
        let file_b = dir.join("b.txt");
        let mk_manifest = |paths: &[PathBuf]| SessionManifest {
            windows: vec![WindowSnap {
                tabs: paths
                    .iter()
                    .enumerate()
                    .map(|(i, p)| TabSnap {
                        path: Some(p.clone()),
                        snapshot_file: Some(format!("tab-{i}.txt")),
                        encoding: "UTF-8".into(),
                        eol: "CRLF".into(),
                        cursor: 0,
                        scroll_line: 0,
                    })
                    .collect(),
                active: 0,
                sidebar_collapsed: false,
                bounds: None,
                maximized: false,
                zoom: 1.0,
            }],
        };

        // Initial save: [A, B]
        let m1 = mk_manifest(&[file_a.clone(), file_b.clone()]);
        store
            .save_session(&m1, &[Rope::from("text of A"), Rope::from("text of B")])
            .expect("initial save");

        // Reorder to [B, A] with modified text, and simulate manifest write failure.
        let m2 = mk_manifest(&[file_b.clone(), file_a.clone()]);
        let save_gen = store.claim_save_generation();
        let err = store.save_session_generation_inner(
            save_gen,
            &m2,
            &[Rope::from("NEW text of B"), Rope::from("NEW text of A")],
            true,
        );
        assert!(err.is_err(), "simulated manifest write must fail");

        // Loading the session must still return [A -> "text of A", B -> "text of B"].
        let (loaded_m, loaded_b) = store.load_session().expect("previous session intact");
        assert_eq!(loaded_m.windows[0].tabs[0].path.as_ref(), Some(&file_a));
        assert_eq!(loaded_m.windows[0].tabs[1].path.as_ref(), Some(&file_b));
        assert_eq!(loaded_b[0], Rope::from("text of A"));
        assert_eq!(loaded_b[1], Rope::from("text of B"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_manifest_is_backed_up_with_its_slots() {
        let dir = temp_config("corrupt-manifest");
        let store = SessionStore::new(dir.clone());
        fs::create_dir_all(store.session_dir()).expect("mkdir");
        fs::write(store.manifest_path(), "{ not valid json").expect("corrupt manifest");
        fs::write(store.session_dir().join("tab-0.txt"), "precious note").expect("seed slot");

        assert!(store.load_session().is_none());

        let backup_dir = fs::read_dir(store.session_dir())
            .expect("read_dir")
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("corrupt-"))
            .expect("backup dir created")
            .path();
        assert_eq!(
            fs::read_to_string(backup_dir.join("manifest.json")).expect("bak manifest"),
            "{ not valid json"
        );
        assert_eq!(
            fs::read_to_string(backup_dir.join("tab-0.txt")).expect("bak slot"),
            "precious note"
        );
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

    #[test]
    fn clear_session_blocks_older_in_flight_save_generation() {
        let dir = temp_config("clear-blocks-stale-save");
        let store = SessionStore::new(dir.clone());
        let manifest = fresh_manifest();
        let buffers = vec![Rope::from("closed tab text")];

        // Simulate a background snapshot claiming a generation right before
        // the user closes the last tab and calls clear_session().
        let stale_gen = store.claim_save_generation();
        store.clear_session().expect("clear_session");

        // The older queued snapshot now finishes: it must be skipped so the
        // cleared session stays empty.
        store
            .save_session_generation(stale_gen, &manifest, &buffers)
            .expect("stale save returns Ok(())");
        assert!(
            store.load_session().is_none(),
            "an older in-flight save must not resurrect a cleared session"
        );

        // A genuinely newer save after clear_session still works.
        let newer_gen = store.claim_save_generation();
        store
            .save_session_generation(newer_gen, &manifest, &buffers)
            .expect("newer save succeeds");
        assert!(store.load_session().is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_manifest_or_slot_backs_up_session_and_returns_warning() {
        // Case A: manifest.json exists as a directory -> non-NotFound read error.
        let dir_a = temp_config("unreadable-manifest");
        let store_a = SessionStore::new(dir_a.clone());
        fs::create_dir_all(store_a.manifest_path()).expect("manifest dir");
        fs::write(store_a.session_dir().join("tab-0.txt"), "unsaved gold").expect("seed slot");

        match store_a.load_session_checked() {
            SessionLoadResult::Failed { warning } => {
                assert!(warning.contains("Backed up"), "warning={warning}");
            }
            _ => panic!("non-NotFound manifest read failure must report Failed, not Empty"),
        }
        let backup_a = fs::read_dir(store_a.session_dir())
            .expect("read_dir")
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("corrupt-"))
            .expect("backup folder created")
            .path();
        assert_eq!(
            fs::read_to_string(backup_a.join("tab-0.txt")).expect("backed up slot"),
            "unsaved gold"
        );
        let _ = fs::remove_dir_all(&dir_a);

        // Case B: manifest parses, but one referenced slot is missing/unreadable.
        let dir_b = temp_config("unreadable-slot");
        let store_b = SessionStore::new(dir_b.clone());
        let manifest = SessionManifest {
            windows: vec![WindowSnap {
                tabs: vec![
                    TabSnap {
                        path: None,
                        snapshot_file: Some("good.txt".to_owned()),
                        encoding: Encoding::Utf8.label().to_owned(),
                        eol: LineEnding::Lf.label().to_owned(),
                        cursor: 0,
                        scroll_line: 0,
                    },
                    TabSnap {
                        path: None,
                        snapshot_file: Some("missing.txt".to_owned()),
                        encoding: Encoding::Utf8.label().to_owned(),
                        eol: LineEnding::Lf.label().to_owned(),
                        cursor: 0,
                        scroll_line: 0,
                    },
                ],
                active: 0,
                sidebar_collapsed: false,
                bounds: None,
                maximized: false,
                zoom: 1.0,
            }],
        };
        fs::create_dir_all(store_b.session_dir()).expect("mkdir");
        write_json_atomic(&store_b.manifest_path(), &manifest).expect("write manifest");
        fs::write(store_b.session_dir().join("good.txt"), "still intact").expect("seed good");

        match store_b.load_session_checked() {
            SessionLoadResult::Loaded { slots, warning, .. } => {
                assert_eq!(
                    slots[0].as_ref().map(|r| r.to_string()),
                    Some("still intact".to_owned())
                );
                assert!(slots[1].is_none());
                assert!(
                    warning.as_deref().is_some_and(|w| w.contains("Backed up")),
                    "warning={warning:?}"
                );
            }
            _ => panic!("partial slot failure should still load good tabs with a warning"),
        }
        let backup_b = fs::read_dir(store_b.session_dir())
            .expect("read_dir")
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("partial-"))
            .expect("partial backup folder created")
            .path();
        assert_eq!(
            fs::read_to_string(backup_b.join("good.txt")).expect("backed up good slot"),
            "still intact"
        );
        let _ = fs::remove_dir_all(&dir_b);
    }

    #[cfg(windows)]
    #[test]
    fn locked_slot_copy_failure_persists_protection_across_restart_and_honest_banner() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_config("locked-slot-protected");
        let store = SessionStore::new(dir.clone());
        let initial_manifest = SessionManifest {
            windows: vec![WindowSnap {
                tabs: vec![TabSnap {
                    path: None,
                    snapshot_file: Some("slot-locked.txt".to_owned()),
                    encoding: Encoding::Utf8.label().to_owned(),
                    eol: LineEnding::Lf.label().to_owned(),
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
            .save_session(
                &initial_manifest,
                &[Rope::from_str("precious unsaved note")],
            )
            .expect("seed initial session");
        let saved_manifest: SessionManifest = serde_json::from_str(
            &fs::read_to_string(store.manifest_path()).expect("read manifest"),
        )
        .expect("parse manifest");
        let slot_name = saved_manifest.windows[0].tabs[0]
            .snapshot_file
            .clone()
            .expect("slot name");
        let slot_path = store.session_dir().join(&slot_name);

        // Hold an exclusive lock (share_mode = 0) so both open and fs::copy fail.
        let lock_handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&slot_path)
            .expect("lock slot exclusively");

        match store.load_session_checked() {
            SessionLoadResult::Loaded { slots, warning, .. } => {
                assert!(slots[0].is_none(), "locked slot could not be read");
                let w = warning.expect("must return warning");
                assert!(
                    !w.to_ascii_lowercase().contains("backed up"),
                    "banner must not claim 'Backed up' when copy failed: {w}"
                );
            }
            _ => panic!("expected Loaded with warning"),
        }
        assert!(
            store
                .load_protected_slots()
                .expect("read protected-slots.json")
                .contains(&slot_name),
            "uncopied slot must be persisted in protected-slots.json"
        );

        // Simulate lock release + app restart with a fresh SessionStore and a new save
        // that drops the old tab completely.
        drop(lock_handle);
        let restarted = SessionStore::new(dir.clone());
        restarted
            .save_session(&fresh_manifest(), &[Rope::from_str("brand new tab")])
            .expect("save new session after restart");

        // The previously locked slot must NOT have been pruned across the restart.
        assert!(
            slot_path.exists(),
            "protected slot must not be pruned by later saves even after restart"
        );
        assert_eq!(
            fs::read_to_string(&slot_path).expect("read preserved slot"),
            "precious unsaved note"
        );

        // Once the lock is gone, the next load_session_checked copies it into
        // recovered-* and clears protected-slots.json.
        let _ = restarted.load_session_checked();
        assert!(
            restarted
                .load_protected_slots()
                .expect("read cleared protected-slots.json")
                .is_empty(),
            "protected list clears once the slot has been copied to recovery backup"
        );
        let recovered = fs::read_dir(restarted.session_dir())
            .expect("read_dir")
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("recovered-"))
            .expect("recovered backup folder created")
            .path();
        assert_eq!(
            fs::read_to_string(recovered.join(&slot_name)).expect("read recovered copy"),
            "precious unsaved note"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_protected_slots_skips_pruning_and_returns_error() {
        let dir = temp_config("unreadable-protected-list");
        let store = SessionStore::new(dir.clone());
        store
            .save_session(&fresh_manifest(), &[Rope::from_str("keep old slot")])
            .expect("seed session");
        let old_manifest: SessionManifest = serde_json::from_str(
            &fs::read_to_string(store.manifest_path()).expect("read manifest"),
        )
        .expect("parse manifest");
        let old_slot = old_manifest.windows[0].tabs[0]
            .snapshot_file
            .clone()
            .expect("old slot");
        let old_slot_path = store.session_dir().join(&old_slot);

        // Corrupt protected-slots.json (non-NotFound read/parse error).
        fs::write(store.protected_slots_path(), "{not valid json").expect("seed corrupt list");

        // Save a new session: must return an error AND skip pruning old_slot.
        let err = store
            .save_session(&fresh_manifest(), &[Rope::from_str("newer text")])
            .expect_err("unreadable protected-slots.json must surface error");
        assert!(
            err.to_string().contains("protected-slots.json"),
            "error must mention protected-slots.json: {err}"
        );
        assert!(
            old_slot_path.exists(),
            "old slot must NOT be pruned when protected-slots.json is unreadable"
        );
        assert_eq!(
            fs::read_to_string(&old_slot_path).expect("old slot intact"),
            "keep old slot"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn failed_protected_slots_write_skips_pruning_and_surfaces_error() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = temp_config("failed-protected-list-write");
        let store = SessionStore::new(dir.clone());
        store
            .save_session(&fresh_manifest(), &[Rope::from_str("never lose this")])
            .expect("seed session");
        let saved_manifest: SessionManifest = serde_json::from_str(
            &fs::read_to_string(store.manifest_path()).expect("read manifest"),
        )
        .expect("parse manifest");
        let slot_name = saved_manifest.windows[0].tabs[0]
            .snapshot_file
            .clone()
            .expect("slot name");
        let slot_path = store.session_dir().join(&slot_name);

        // Block protected-slots.json with a directory so writing the list fails,
        // AND hold an exclusive lock on the slot so load + copy both fail.
        fs::create_dir_all(store.protected_slots_path()).expect("block protected-slots.json");
        let lock_handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&slot_path)
            .expect("lock slot exclusively");

        match store.load_session_checked() {
            SessionLoadResult::Loaded { warning, .. } => {
                let w = warning.expect("must warn");
                assert!(
                    !w.to_ascii_lowercase().contains("backed up"),
                    "must not claim Backed up when list write failed: {w}"
                );
                assert!(
                    w.contains("protected-slots.json"),
                    "warning must report protected-slots.json write failure: {w}"
                );
            }
            _ => panic!("expected Loaded with warning"),
        }

        // Release slot lock while protected-slots.json is still blocked:
        // save_session must fail, skip pruning, and keep slot_path intact.
        drop(lock_handle);
        let err = store
            .save_session(&fresh_manifest(), &[Rope::from_str("replacement")])
            .expect_err("save must report protected-slots.json write failure");
        assert!(
            err.to_string().contains("protected-slots.json"),
            "error must report protected-slots.json: {err}"
        );
        assert!(
            slot_path.exists(),
            "slot must NOT be pruned when protected-slots.json write failed"
        );

        // Once protected-slots.json is unblocked, save_session flushes the pending
        // protection list and STILL preserves slot_path.
        fs::remove_dir(store.protected_slots_path()).expect("unblock protected-slots.json");
        store
            .save_session(&fresh_manifest(), &[Rope::from_str("replacement")])
            .expect("save succeeds once protected-slots.json is writable");
        assert!(
            slot_path.exists(),
            "slot must remain protected after pending list flushes"
        );
        assert!(
            store
                .load_protected_slots()
                .expect("read flushed list")
                .contains(&slot_name),
            "flushed protected-slots.json must contain the preserved slot"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
