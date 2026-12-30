//! Theme palettes: Style (Default / Lagoon) × Mode (Light / Dark / OLED)
//! tokens. Style and mode are independent axes; `Palette::for_theme`
//! resolves the combination.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{Rgba, WindowAppearance, rgb, rgba};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeKind {
    Light,
    Dark,
    Oled,
    /// Follow the operating system's light/dark setting. Never has a
    /// palette of its own: resolve it with [`ThemeKind::resolve`].
    #[default]
    System,
}

impl ThemeKind {
    pub fn all() -> [Self; 4] {
        [Self::Light, Self::Dark, Self::Oled, Self::System]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Oled => "OLED",
            Self::System => "System",
        }
    }

    /// Collapse a system-preference choice to the concrete mode the OS
    /// window is currently using. Explicit modes pass through, so this
    /// is safe to call unconditionally.
    pub fn resolve(self, appearance: WindowAppearance) -> Self {
        match self {
            Self::System => match appearance {
                WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
            },
            other => other,
        }
    }
}

/// Theme style axis, independent of [`ThemeKind`] (the mode). `Scintilla`
/// is the warm original palette; `Lagoon` is the cool oceanic palette;
/// `System` follows Windows 11 Notepad (Fluent 2 / WinUI 3 surfaces plus
/// the live Windows accent color) in Light and Dark modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeStyle {
    #[serde(alias = "default")]
    Scintilla,
    Lagoon,
    Rose,
    #[default]
    System,
}

impl ThemeStyle {
    pub fn all() -> [Self; 4] {
        [Self::Scintilla, Self::Lagoon, Self::Rose, Self::System]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Scintilla => "Scintilla",
            Self::Lagoon => "Lagoon",
            Self::Rose => "Rose",
            Self::System => "System",
        }
    }

    /// Whether OLED mode is supported by this palette style.
    pub fn supports_oled(self) -> bool {
        !matches!(self, Self::System)
    }

    /// Short description shown below the Palette selector in Settings.
    pub fn description(self) -> &'static str {
        match self {
            Self::Scintilla => {
                "Warm editorial parchment and ink surfaces with amber accents. Supports Light, Dark, and OLED."
            }
            Self::Lagoon => {
                "Cool slate and deep-water surfaces with teal accents. Supports Light, Dark, and OLED."
            }
            Self::Rose => {
                "Soft blush and rosewood surfaces with muted crimson-pink accents. Supports Light, Dark, and OLED."
            }
            Self::System => {
                "Follows Windows 11 Notepad surfaces and your Windows accent color. OLED is unavailable in System mode."
            }
        }
    }
}

/// Live Windows accent colors read from Personalization → Colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WindowsAccent {
    /// WinUI 3 `SystemAccentColorDark1` (used for Light mode controls/accent).
    light_mode_accent: u32,
    /// WinUI 3 `SystemAccentColorLight2` (used for Dark mode controls/accent).
    dark_mode_accent: u32,
    /// Base DWM accent color (`0xRRGGBB`).
    base_accent: u32,
    /// Whether "Show accent color on title bars and window borders" is on.
    color_prevalence: bool,
}

impl Default for WindowsAccent {
    fn default() -> Self {
        // Canonical Windows 11 default blue (#0078D4) AccentPalette stops.
        Self {
            light_mode_accent: 0x005fb8,
            dark_mode_accent: 0x60cdff,
            base_accent: 0x0078d4,
            color_prevalence: false,
        }
    }
}

/// Blend `fg` onto `bg` by `alpha` (`0.0..=1.0`) in sRGB channel space.
fn blend_rgb(bg: u32, fg: u32, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |shift: u32| -> u32 {
        let b = ((bg >> shift) & 0xff) as f32;
        let f = ((fg >> shift) & 0xff) as f32;
        ((b * (1.0 - a) + f * a).round() as u32).min(255)
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// Parse WinUI 3's 32-byte `AccentPalette` registry blob (8 × 4-byte RGBA).
/// Index 1 = Light2 (Dark mode accent), Index 3 = Base, Index 4 = Dark1 (Light mode accent).
fn parse_accent_palette(bytes: &[u8]) -> Option<(u32, u32, u32)> {
    if bytes.len() < 20 {
        return None;
    }
    let read_rgb = |idx: usize| -> u32 {
        let o = idx * 4;
        ((bytes[o] as u32) << 16) | ((bytes[o + 1] as u32) << 8) | (bytes[o + 2] as u32)
    };
    Some((read_rgb(4), read_rgb(1), read_rgb(3)))
}

#[cfg(windows)]
fn read_windows_accent() -> WindowsAccent {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD, RegGetValueW,
    };
    use windows::core::PCWSTR;

    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let mut out = WindowsAccent::default();

    // 1. Read WinUI 3 AccentPalette (Explorer\Accent\AccentPalette).
    let accent_key = wide(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent");
    let palette_val = wide("AccentPalette");
    let mut buf = [0u8; 32];
    let mut len = buf.len() as u32;
    // SAFETY: both strings are NUL-terminated UTF-16 buffers valid for the
    // synchronous RegGetValueW call; `buf` is writable for `len` bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(accent_key.as_ptr()),
            PCWSTR(palette_val.as_ptr()),
            RRF_RT_REG_BINARY,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        )
    };
    if status.is_ok()
        && let Some((dark1, light2, base)) = parse_accent_palette(&buf[..len as usize])
    {
        out.light_mode_accent = dark1;
        out.dark_mode_accent = light2;
        out.base_accent = base;
    } else {
        // Fallback: DWM\AccentColor (0xAABBGGRR).
        let dwm_key = wide(r"Software\Microsoft\Windows\DWM");
        let accent_val = wide("AccentColor");
        let mut abgr = 0u32;
        let mut dw_len = std::mem::size_of::<u32>() as u32;
        // SAFETY: valid NUL-terminated UTF-16 strings and stack u32 destination.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(dwm_key.as_ptr()),
                PCWSTR(accent_val.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut abgr as *mut u32).cast()),
                Some(&mut dw_len),
            )
        };
        if status.is_ok() {
            let r = abgr & 0xff;
            let g = (abgr >> 8) & 0xff;
            let b = (abgr >> 16) & 0xff;
            let rgb_val = (r << 16) | (g << 8) | b;
            out.base_accent = rgb_val;
            out.light_mode_accent = blend_rgb(rgb_val, 0x000000, 0.18);
            out.dark_mode_accent = blend_rgb(rgb_val, 0xffffff, 0.32);
        }
    }

    // 2. Read DWM\ColorPrevalence ("Show accent color on title bars and window borders").
    let dwm_key = wide(r"Software\Microsoft\Windows\DWM");
    let prev_val = wide("ColorPrevalence");
    let mut prevalence = 0u32;
    let mut prev_len = std::mem::size_of::<u32>() as u32;
    // SAFETY: valid NUL-terminated UTF-16 strings and stack u32 destination.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(dwm_key.as_ptr()),
            PCWSTR(prev_val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut prevalence as *mut u32).cast()),
            Some(&mut prev_len),
        )
    };
    if status.is_ok() {
        out.color_prevalence = prevalence != 0;
    }

    out
}

#[cfg(not(windows))]
fn read_windows_accent() -> WindowsAccent {
    WindowsAccent::default()
}

/// Watches the Windows accent and DWM registry keys using
/// `RegNotifyChangeKeyValue` and increments `generation` whenever the live
/// Windows accent color or title-bar prevalence actually changes.
///
/// Sleeps inside `WaitForMultipleObjects` at 0% idle CPU and exits cleanly
/// when dropped via a dedicated manual-reset shutdown event.
pub struct AccentWatcher {
    generation: Arc<AtomicU64>,
    #[cfg(windows)]
    stop_event: Option<win_watch::OwnedHandle>,
    #[cfg(windows)]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl AccentWatcher {
    /// Start watching the live Windows accent keys. Returns `None` if the
    /// platform does not support watching or neither registry key could be
    /// opened (the app continues normally using the startup accent).
    pub fn spawn() -> Option<Self> {
        #[cfg(windows)]
        {
            Self::spawn_keys(
                &[
                    r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent",
                    r"Software\Microsoft\Windows\DWM",
                ],
                true,
            )
        }
        #[cfg(not(windows))]
        {
            None
        }
    }

    pub fn generation(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.generation)
    }

    #[cfg(windows)]
    fn spawn_keys(subkeys: &[&str], filter_by_accent: bool) -> Option<Self> {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, RegOpenKeyExW,
        };
        use windows::Win32::System::Threading::{CreateEventW, SetEvent};
        use windows::core::PCWSTR;

        let stop_raw = {
            // SAFETY: null security attributes and unnamed manual-reset event.
            unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?
        };
        let stop_handle = win_watch::OwnedHandle(stop_raw);
        let stop_for_thread = win_watch::SharedEvent(stop_raw);

        let mut watches: Vec<(win_watch::OwnedRegKey, win_watch::OwnedHandle)> = Vec::new();
        for subkey in subkeys {
            let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
            let mut key = HKEY::default();
            // SAFETY: `wide` is NUL-terminated and `key` receives the opened handle.
            let status = unsafe {
                RegOpenKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(wide.as_ptr()),
                    Some(0),
                    KEY_NOTIFY,
                    &mut key,
                )
            };
            if status.is_ok()
                && let Ok(ev) = {
                    // SAFETY: unnamed manual-reset event.
                    unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
                }
            {
                watches.push((win_watch::OwnedRegKey(key), win_watch::OwnedHandle(ev)));
            }
        }
        if watches.is_empty() {
            return None;
        }

        let generation = Arc::new(AtomicU64::new(0));
        let gen_for_thread = Arc::clone(&generation);
        let ready_raw = {
            // SAFETY: unnamed manual-reset event used only to confirm initial
            // `RegNotifyChangeKeyValue` arming before `spawn_keys` returns.
            unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?
        };
        let ready_handle = win_watch::OwnedHandle(ready_raw);
        let ready_for_thread = win_watch::SharedEvent(ready_raw);

        let thread = std::thread::Builder::new()
            .name("scintilla-accent-watch".to_owned())
            .spawn(move || {
                win_watch::watch_loop(
                    watches,
                    stop_for_thread,
                    ready_for_thread,
                    gen_for_thread,
                    filter_by_accent,
                );
            })
            .ok()?;

        // Wait briefly for the watcher thread to arm its initial notifications
        // so callers (and tests) never race a write before registration.
        // SAFETY: `ready_handle.0` is a valid event handle owned by this frame.
        unsafe {
            let _ = windows::Win32::System::Threading::WaitForSingleObject(ready_handle.0, 2000);
        }
        drop(ready_handle);

        // Keep `SetEvent` referenced for Drop; compiler sees usage in Drop impl.
        let _ = (HANDLE::default(), SetEvent);
        Some(Self {
            generation,
            stop_event: Some(stop_handle),
            thread: Some(thread),
        })
    }
}

#[cfg(windows)]
impl Drop for AccentWatcher {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop_event {
            // SAFETY: `stop.0` is a valid event handle that stays open until
            // after `thread.join()` completes below.
            let _ = unsafe { windows::Win32::System::Threading::SetEvent(stop.0) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        // Close the stop event only after the watcher thread has exited.
        self.stop_event.take();
    }
}

#[cfg(windows)]
mod win_watch {
    use super::{AtomicU64, Ordering, read_windows_accent};
    use std::sync::Arc;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Registry::{
        HKEY, REG_NOTIFY_CHANGE_LAST_SET, RegCloseKey, RegNotifyChangeKeyValue,
    };
    use windows::Win32::System::Threading::{
        INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    };

    /// Coalesce burst writes from Windows Settings into one repaint.
    const COALESCE_MS: u32 = 50;

    pub(super) struct OwnedHandle(pub HANDLE);
    // SAFETY: Win32 event handles are kernel objects valid across threads in
    // the same process; ownership transfers uniquely into the watcher or Drop.
    unsafe impl Send for OwnedHandle {}
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is uniquely owned by this guard.
                let _ = unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub(super) struct OwnedRegKey(pub HKEY);
    // SAFETY: Win32 HKEY kernel handles are valid across threads in the same process.
    unsafe impl Send for OwnedRegKey {}
    impl Drop for OwnedRegKey {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is uniquely owned by this guard.
                let _ = unsafe { RegCloseKey(self.0) };
            }
        }
    }

    /// Non-owning handle view whose underlying `OwnedHandle` is guaranteed to
    /// outlive the watcher thread (joined before closing in `AccentWatcher::drop`).
    #[derive(Clone, Copy)]
    pub(super) struct SharedEvent(pub HANDLE);
    // SAFETY: Win32 event handles are safe to wait on / signal from any thread
    // while kept open by the parent `OwnedHandle`.
    unsafe impl Send for SharedEvent {}

    fn arm(key: HKEY, event: HANDLE) -> bool {
        // SAFETY: `event` is a valid manual-reset event handle.
        let _ = unsafe { ResetEvent(event) };
        // SAFETY: `key` is a valid HKEY opened with `KEY_NOTIFY` and `event`
        // stays alive for the lifetime of the thread.
        unsafe {
            RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, Some(event), true)
                .is_ok()
        }
    }

    pub(super) fn watch_loop(
        watches: Vec<(OwnedRegKey, OwnedHandle)>,
        stop: SharedEvent,
        ready: SharedEvent,
        generation: Arc<AtomicU64>,
        filter_by_accent: bool,
    ) {
        let mut armed = false;
        for (key, ev) in &watches {
            if arm(key.0, ev.0) {
                armed = true;
            }
        }
        // SAFETY: `ready.0` is valid until `spawn_keys` receives this signal.
        let _ = unsafe { SetEvent(ready.0) };
        if !armed {
            return;
        }

        let mut handles: Vec<HANDLE> = Vec::with_capacity(1 + watches.len());
        handles.push(stop.0);
        for (_, ev) in &watches {
            handles.push(ev.0);
        }

        let mut last_accent = if filter_by_accent {
            Some(read_windows_accent())
        } else {
            None
        };

        loop {
            // SAFETY: all handles in `handles` stay valid for the full loop
            // (`stop` is closed only after `join()` in `AccentWatcher::drop`).
            let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            let idx = wait.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            // Index 0 is the shutdown event; any unexpected wait result exits cleanly.
            if idx == 0 || idx >= handles.len() {
                break;
            }

            // Coalesce burst registry writes, staying interruptible by shutdown.
            // SAFETY: `stop.0` is a valid event handle.
            if unsafe { WaitForSingleObject(stop.0, COALESCE_MS) } == WAIT_OBJECT_0 {
                break;
            }

            // Re-arm every triggered watch before sampling so changes during
            // sampling are never missed.
            let mut any_armed = false;
            for (key, ev) in &watches {
                // SAFETY: `ev.0` is a valid event handle.
                let signalled = unsafe { WaitForSingleObject(ev.0, 0) } == WAIT_OBJECT_0;
                if signalled {
                    if arm(key.0, ev.0) {
                        any_armed = true;
                    }
                } else {
                    any_armed = true;
                }
            }

            let changed = match &mut last_accent {
                Some(prev) => {
                    let now = read_windows_accent();
                    if now != *prev {
                        *prev = now;
                        true
                    } else {
                        false
                    }
                }
                None => true,
            };
            if changed {
                generation.fetch_add(1, Ordering::Release);
            }
            if !any_armed {
                break;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    /// Editor canvas.
    pub bg: Rgba,
    /// Left panel / chrome surfaces.
    pub panel: Rgba,
    /// Inactive tab card.
    pub card: Rgba,
    /// Active tab card / raised surfaces.
    pub active_card: Rgba,
    /// Settings inputs, menus.
    pub menu: Rgba,
    /// Hover highlight for rows inside `menu` surfaces (dropdowns, context
    /// menus, popovers). Always contrasts perceptibly against `menu`.
    pub menu_hover: Rgba,
    pub border: Rgba,
    pub text: Rgba,
    pub text_dim: Rgba,
    pub accent: Rgba,
    pub selection: Rgba,
    pub find_match: Rgba,
    pub danger: Rgba,
    pub ok: Rgba,
    /// Optional explicit current-line highlight (including alpha). When
    /// `None`, falls back to `text` at 6% opacity.
    pub current_line: Option<Rgba>,
}

/// WCAG 2.1 sRGB channel linearization for relative luminance.
fn linearize_srgb(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.1 relative luminance (`0.0` for black, `1.0` for white).
fn relative_luminance(c: Rgba) -> f32 {
    0.2126 * linearize_srgb(c.r) + 0.7152 * linearize_srgb(c.g) + 0.0722 * linearize_srgb(c.b)
}

/// WCAG 2.1 contrast ratio (`1.0..=21.0`).
fn contrast_ratio(l1: f32, l2: f32) -> f32 {
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

impl Palette {
    pub fn current_line_fill(self) -> Rgba {
        self.current_line.unwrap_or(Rgba {
            a: 0.06,
            ..self.text
        })
    }

    /// High-contrast glyph ink for text painted directly over `self.accent`
    /// (such as the active Find match highlight). Guarantees ≥ 4.58:1 WCAG AA
    /// contrast across all built-in palettes and any live Windows accent color.
    pub fn text_on_accent(self) -> Rgba {
        let accent_lum = relative_luminance(self.accent);
        let dark = rgb(0x000000);
        let light = rgb(0xffffff);
        if contrast_ratio(accent_lum, 0.0) >= contrast_ratio(accent_lum, 1.0) {
            dark
        } else {
            light
        }
    }
    pub fn for_kind(kind: ThemeKind) -> Self {
        Self::for_theme(ThemeStyle::Scintilla, kind)
    }

    /// The palette a settings entry means in this window: `System` is
    /// resolved against the OS appearance before the mode lookup.
    pub fn for_settings(style: ThemeStyle, kind: ThemeKind, appearance: WindowAppearance) -> Self {
        Self::for_theme(style, kind.resolve(appearance))
    }

    /// Palette for a (style, mode) combination.
    pub fn for_theme(style: ThemeStyle, kind: ThemeKind) -> Self {
        // `System` carries no palette of its own: real callers resolve it
        // against the window appearance first (`for_settings`). Direct
        // callers fall back to the Dark palette, the app's default mode.
        let kind = kind.resolve(WindowAppearance::Dark);
        match (style, kind) {
            // Keeps the match total after resolution.
            (_, ThemeKind::System) => Self::for_theme(style, ThemeKind::Dark),
            (ThemeStyle::Lagoon, ThemeKind::Light) => Self {
                bg: rgb(0xf2f7f9),
                panel: rgb(0xe6eff3),
                card: rgb(0xfafcfd),
                active_card: rgb(0xffffff),
                menu: rgb(0xfafcfd),
                menu_hover: rgb(0xe2eef3),
                border: rgb(0xc8dbe3),
                text: rgb(0x0a1a22),
                text_dim: rgb(0x4a6572),
                accent: rgb(0x007b8a),
                selection: rgb(0xb8e6ee),
                find_match: rgb(0x78b9c4),
                danger: rgb(0xb3543f),
                ok: rgb(0x5f7a3d),
                current_line: None,
            },
            (ThemeStyle::Lagoon, ThemeKind::Dark) => Self {
                bg: rgb(0x0e1920),
                panel: rgb(0x081015),
                card: rgb(0x112029),
                active_card: rgb(0x162e3b),
                menu: rgb(0x112029),
                menu_hover: rgb(0x1c3544),
                border: rgb(0x23475b),
                text: rgb(0xf0fafd),
                text_dim: rgb(0x88adbd),
                accent: rgb(0x00fffb),
                selection: rgb(0x1f7898),
                find_match: rgb(0x12485c),
                danger: rgb(0xd47a6b),
                ok: rgb(0x9ab87a),
                current_line: None,
            },
            (ThemeStyle::Lagoon, ThemeKind::Oled) => Self {
                bg: rgb(0x000000),
                panel: rgb(0x05090c),
                card: rgb(0x0c161d),
                active_card: rgb(0x12232f),
                menu: rgb(0x0c161d),
                menu_hover: rgb(0x162936),
                border: rgb(0x23475b),
                text: rgb(0xf0fafd),
                text_dim: rgb(0x88adbd),
                accent: rgb(0x00fffb),
                selection: rgb(0x1f7898),
                find_match: rgb(0x12485c),
                danger: rgb(0xe08a7a),
                ok: rgb(0xaac98a),
                current_line: None,
            },
            (ThemeStyle::Rose, ThemeKind::Light) => Self {
                bg: rgb(0xfffaf9),
                panel: rgb(0xfeefee),
                card: rgb(0xf6e5e4),
                active_card: rgb(0xfffaf9),
                menu: rgb(0xfffbfb),
                menu_hover: rgb(0xf2e2e1),
                border: rgb(0xe1d4d3),
                text: rgb(0x24191a),
                text_dim: rgb(0x6f5d5e),
                accent: rgb(0xc44550),
                selection: rgb(0xf3d0d3),
                find_match: rgb(0xebb6be),
                danger: rgb(0xb8323c),
                ok: rgb(0x4a7a52),
                current_line: None,
            },
            (ThemeStyle::Rose, ThemeKind::Dark) => Self {
                bg: rgb(0x181113),
                panel: rgb(0x110b0d),
                card: rgb(0x21171a),
                active_card: rgb(0x2c1f23),
                menu: rgb(0x1e1417),
                menu_hover: rgb(0x2f2025),
                border: rgb(0x473137),
                text: rgb(0xfcf4f5),
                text_dim: rgb(0xb89ca2),
                accent: rgb(0xf07b87),
                selection: rgb(0x5c2833),
                find_match: rgb(0x70343f),
                danger: rgb(0xf28b82),
                ok: rgb(0x8ec497),
                current_line: Some(rgba(0xf07b8712)),
            },
            (ThemeStyle::Rose, ThemeKind::Oled) => Self {
                bg: rgb(0x000000),
                panel: rgb(0x0a0607),
                card: rgb(0x140c0e),
                active_card: rgb(0x1f1316),
                menu: rgb(0x130c0e),
                menu_hover: rgb(0x25171b),
                border: rgb(0x3d282e),
                text: rgb(0xfcf4f5),
                text_dim: rgb(0xb5999f),
                accent: rgb(0xf07b87),
                selection: rgb(0x572430),
                find_match: rgb(0x6b303b),
                danger: rgb(0xf4948c),
                ok: rgb(0x98cca0),
                current_line: None,
            },
            (ThemeStyle::Scintilla, ThemeKind::Dark) => Self {
                bg: rgb(0x161618),
                panel: rgb(0x101012),
                card: rgb(0x202023),
                active_card: rgb(0x28282c),
                menu: rgb(0x1c1c1f),
                menu_hover: rgb(0x2a2a2f),
                border: rgb(0x484851),
                text: rgb(0xfef9f1),
                text_dim: rgb(0xb3a894),
                accent: rgb(0xc4a46b),
                selection: rgb(0xb0964f),
                find_match: rgb(0x5e4b26),
                danger: rgb(0xd47a6b),
                ok: rgb(0x9ab87a),
                current_line: Some(rgba(0xd553530f)),
            },
            (ThemeStyle::Scintilla, ThemeKind::Oled) => Self {
                bg: rgb(0x000000),
                panel: rgb(0x0b0b0a),
                card: rgb(0x141311),
                active_card: rgb(0x201e1a),
                menu: rgb(0x151412),
                menu_hover: rgb(0x24221e),
                border: rgb(0x484851),
                text: rgb(0xfef9f1),
                text_dim: rgb(0xb3a894),
                accent: rgb(0xc4a46b),
                selection: rgb(0xb0964f),
                find_match: rgb(0x5e4b26),
                danger: rgb(0xe08a7a),
                ok: rgb(0xaac98a),
                current_line: None,
            },
            (ThemeStyle::System, ThemeKind::Light) => {
                Self::system_palette_with_accent(false, read_windows_accent())
            }
            // OLED is not part of Windows 11 Notepad's Fluent 2 palette:
            // resolve OLED cleanly to Windows 11 Dark.
            (ThemeStyle::System, ThemeKind::Dark | ThemeKind::Oled) => {
                Self::system_palette_with_accent(true, read_windows_accent())
            }
            (ThemeStyle::Scintilla, ThemeKind::Light) => Self {
                bg: rgb(0xf7f3ec),
                panel: rgb(0xefe9dd),
                card: rgb(0xe7dfd0),
                active_card: rgb(0xfffaf0),
                menu: rgb(0xfbf7ee),
                menu_hover: rgb(0xe7dfd0),
                border: rgb(0xd8cdb8),
                text: rgb(0x2b2620),
                text_dim: rgb(0x7a6f5c),
                accent: rgb(0x9c7838),
                selection: rgb(0xe8dcc0),
                find_match: rgb(0xf0e3c2),
                danger: rgb(0xb3543f),
                ok: rgb(0x5f7a3d),
                current_line: None,
            },
        }
    }

    /// Construct the Windows 11 Notepad (Fluent 2 / WinUI 3) palette from a
    /// concrete [`WindowsAccent`] snapshot (pure, deterministic for tests).
    fn system_palette_with_accent(dark: bool, win: WindowsAccent) -> Self {
        if dark {
            let bg_hex = 0x272727;
            let base_panel = 0x202020;
            let panel_hex = if win.color_prevalence {
                blend_rgb(base_panel, win.base_accent, 0.14)
            } else {
                base_panel
            };
            let accent_hex = win.dark_mode_accent;
            let selection_hex = blend_rgb(bg_hex, win.base_accent, 0.42);
            Self {
                bg: rgb(bg_hex),
                panel: rgb(panel_hex),
                card: rgb(0x2d2d2d),
                active_card: rgb(0x383838),
                menu: rgb(0x2c2c2c),
                menu_hover: rgb(0x383838),
                border: rgb(0x3d3d3d),
                text: rgb(0xffffff),
                text_dim: rgb(0xa8a8a8),
                accent: rgb(accent_hex),
                selection: rgb(selection_hex),
                find_match: rgb(0x66551b),
                danger: rgb(0xff99a4),
                ok: rgb(0x6ccb5f),
                current_line: None,
            }
        } else {
            let bg_hex = 0xffffff;
            let base_panel = 0xf3f3f3;
            let panel_hex = if win.color_prevalence {
                blend_rgb(base_panel, win.base_accent, 0.10)
            } else {
                base_panel
            };
            let accent_hex = win.light_mode_accent;
            let selection_hex = blend_rgb(bg_hex, win.base_accent, 0.26);
            Self {
                bg: rgb(bg_hex),
                panel: rgb(panel_hex),
                card: rgb(0xfbfbfb),
                active_card: rgb(0xffffff),
                menu: rgb(0xfcfcfc),
                menu_hover: rgb(0xefefef),
                border: rgb(0xe5e5e5),
                text: rgb(0x1a1a1a),
                text_dim: rgb(0x5c5c5c),
                accent: rgb(accent_hex),
                selection: rgb(selection_hex),
                find_match: rgb(0xfde98b),
                danger: rgb(0xc42b1c),
                ok: rgb(0x0f7b0f),
                current_line: None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_theme_resolves_against_window_appearance() {
        use gpui::WindowAppearance;
        assert_eq!(
            ThemeKind::System.resolve(WindowAppearance::Light),
            ThemeKind::Light
        );
        assert_eq!(
            ThemeKind::System.resolve(WindowAppearance::VibrantLight),
            ThemeKind::Light
        );
        assert_eq!(
            ThemeKind::System.resolve(WindowAppearance::Dark),
            ThemeKind::Dark
        );
        assert_eq!(
            ThemeKind::System.resolve(WindowAppearance::VibrantDark),
            ThemeKind::Dark
        );
        // Explicit modes ignore the OS appearance.
        for kind in [ThemeKind::Light, ThemeKind::Dark, ThemeKind::Oled] {
            assert_eq!(kind.resolve(WindowAppearance::Dark), kind);
            assert_eq!(kind.resolve(WindowAppearance::Light), kind);
        }
        // Resolution feeds the same palettes the explicit modes use.
        assert_eq!(
            Palette::for_settings(
                ThemeStyle::Scintilla,
                ThemeKind::System,
                WindowAppearance::Dark
            ),
            Palette::for_theme(ThemeStyle::Scintilla, ThemeKind::Dark)
        );
        assert_eq!(
            Palette::for_settings(
                ThemeStyle::Lagoon,
                ThemeKind::System,
                WindowAppearance::Light
            ),
            Palette::for_theme(ThemeStyle::Lagoon, ThemeKind::Light)
        );
    }

    #[test]
    fn system_is_default_and_oled_canvas_is_true_black() {
        assert_eq!(ThemeKind::default(), ThemeKind::System);
        assert_eq!(ThemeStyle::default(), ThemeStyle::System);
        let oled = Palette::for_kind(ThemeKind::Oled);
        assert_eq!(oled.bg, rgb(0x000000));
        let dark = Palette::for_kind(ThemeKind::Dark);
        assert_eq!(dark.accent, rgb(0xc4a46b));
        // Warm obsidian/graphite Dark: clearly separated from OLED black,
        // with a visible canvas/panel/card hierarchy.
        assert_eq!(dark.bg, rgb(0x161618));
        assert_eq!(dark.panel, rgb(0x101012));
        assert_eq!(dark.card, rgb(0x202023));
        assert_eq!(dark.active_card, rgb(0x28282c));
        assert_eq!(dark.menu, rgb(0x1c1c1f));
        assert_eq!(dark.border, rgb(0x484851));
        assert_eq!(dark.text, rgb(0xfef9f1));
        assert_eq!(dark.text_dim, rgb(0xb3a894));
        assert_eq!(dark.selection, rgb(0xb0964f));
        assert_eq!(dark.find_match, rgb(0x5e4b26));
        assert_eq!(dark.current_line, Some(rgba(0xd553530f)));
        assert_ne!(dark.bg, oled.bg);
        assert_ne!(dark.panel, dark.bg);
        assert_ne!(dark.card, dark.bg);
        let light = Palette::for_kind(ThemeKind::Light);
        assert_eq!(light.accent, rgb(0x9c7838));
        assert_ne!(light.bg, dark.bg);
    }

    #[test]
    fn lagoon_palettes_match_spec() {
        assert_eq!(ThemeStyle::default(), ThemeStyle::System);
        assert_eq!(ThemeKind::default(), ThemeKind::System);
        assert_eq!(
            ThemeStyle::all(),
            [
                ThemeStyle::Scintilla,
                ThemeStyle::Lagoon,
                ThemeStyle::Rose,
                ThemeStyle::System
            ]
        );
        assert_eq!(ThemeStyle::Scintilla.label(), "Scintilla");
        assert_eq!(ThemeStyle::Rose.label(), "Rose");
        assert!(ThemeStyle::Scintilla.supports_oled());
        assert!(ThemeStyle::Lagoon.supports_oled());
        assert!(ThemeStyle::Rose.supports_oled());
        assert!(!ThemeStyle::System.supports_oled());

        let light = Palette::for_theme(ThemeStyle::Lagoon, ThemeKind::Light);
        assert_eq!(light.bg, rgb(0xf2f7f9));
        assert_eq!(light.panel, rgb(0xe6eff3));
        assert_eq!(light.card, rgb(0xfafcfd));
        assert_eq!(light.menu, rgb(0xfafcfd));
        assert_eq!(light.border, rgb(0xc8dbe3));
        assert_eq!(light.text, rgb(0x0a1a22));
        assert_eq!(light.text_dim, rgb(0x4a6572));
        assert_eq!(light.accent, rgb(0x007b8a));
        assert_eq!(light.selection, rgb(0xb8e6ee));
        assert_eq!(light.find_match, rgb(0x78b9c4));

        let dark = Palette::for_theme(ThemeStyle::Lagoon, ThemeKind::Dark);
        assert_eq!(dark.bg, rgb(0x0e1920));
        assert_eq!(dark.panel, rgb(0x081015));
        assert_eq!(dark.card, rgb(0x112029));
        assert_eq!(dark.menu, rgb(0x112029));
        assert_eq!(dark.border, rgb(0x23475b));
        assert_eq!(dark.text, rgb(0xf0fafd));
        assert_eq!(dark.text_dim, rgb(0x88adbd));
        assert_eq!(dark.accent, rgb(0x00fffb));
        assert_eq!(dark.selection, rgb(0x1f7898));
        assert_eq!(dark.find_match, rgb(0x12485c));

        let oled = Palette::for_theme(ThemeStyle::Lagoon, ThemeKind::Oled);
        assert_eq!(oled.bg, rgb(0x000000));
        assert_eq!(oled.panel, rgb(0x05090c));
        assert_eq!(oled.card, rgb(0x0c161d));
        assert_eq!(oled.menu, rgb(0x0c161d));
        assert_eq!(oled.border, rgb(0x23475b));
        assert_eq!(oled.text, rgb(0xf0fafd));
        assert_eq!(oled.text_dim, rgb(0x88adbd));
        assert_eq!(oled.accent, rgb(0x00fffb));
        assert_eq!(oled.selection, rgb(0x1f7898));
        assert_eq!(oled.find_match, rgb(0x12485c));

        // Lagoon is a distinct axis: same mode, different style, different tokens.
        let scintilla_dark = Palette::for_theme(ThemeStyle::Scintilla, ThemeKind::Dark);
        assert_ne!(dark.bg, scintilla_dark.bg);
        assert_ne!(dark.accent, scintilla_dark.accent);

        // Rose palettes: blush Light, rosewood Dark, and pure-black OLED.
        let rose_light = Palette::for_theme(ThemeStyle::Rose, ThemeKind::Light);
        let rose_dark = Palette::for_theme(ThemeStyle::Rose, ThemeKind::Dark);
        let rose_oled = Palette::for_theme(ThemeStyle::Rose, ThemeKind::Oled);
        assert_eq!(rose_light.bg, rgb(0xfffaf9));
        assert_eq!(rose_light.panel, rgb(0xfeefee));
        assert_eq!(rose_oled.bg, rgb(0x000000));
        assert_ne!(rose_dark.bg, rose_oled.bg);
        assert_eq!(rose_dark.accent, rose_oled.accent);
    }

    #[test]
    fn system_palette_matches_windows_11_notepad_and_excludes_oled() {
        let accent = WindowsAccent::default();
        let light = Palette::system_palette_with_accent(false, accent);
        assert_eq!(light.bg, rgb(0xffffff));
        assert_eq!(light.panel, rgb(0xf3f3f3));
        assert_eq!(light.border, rgb(0xe5e5e5));
        assert_eq!(light.text, rgb(0x1a1a1a));
        assert_eq!(light.accent, rgb(0x005fb8));

        let dark = Palette::system_palette_with_accent(true, accent);
        assert_eq!(dark.bg, rgb(0x272727));
        assert_eq!(dark.panel, rgb(0x202020));
        assert_eq!(dark.border, rgb(0x3d3d3d));
        assert_eq!(dark.text, rgb(0xffffff));
        assert_eq!(dark.accent, rgb(0x60cdff));

        // ColorPrevalence tints the chrome panel with the Windows accent.
        let tinted = Palette::system_palette_with_accent(
            true,
            WindowsAccent {
                color_prevalence: true,
                ..accent
            },
        );
        assert_ne!(tinted.panel, dark.panel);
        assert_eq!(tinted.bg, dark.bg);

        // Requesting OLED under System style resolves cleanly to System Dark.
        assert_eq!(
            Palette::for_theme(ThemeStyle::System, ThemeKind::Oled),
            Palette::for_theme(ThemeStyle::System, ThemeKind::Dark)
        );
    }

    #[test]
    fn menu_hover_contrasts_visibly_with_menu_in_every_palette() {
        for style in ThemeStyle::all() {
            for kind in [ThemeKind::Light, ThemeKind::Dark, ThemeKind::Oled] {
                let p = Palette::for_theme(style, kind);
                let delta = (p.menu_hover.r - p.menu.r)
                    .abs()
                    .max((p.menu_hover.g - p.menu.g).abs())
                    .max((p.menu_hover.b - p.menu.b).abs());
                assert!(
                    delta >= 0.04,
                    "{style:?}/{kind:?}: menu_hover {:?} is too close to menu {:?} (delta {delta:.4})",
                    p.menu_hover,
                    p.menu
                );
            }
        }
    }

    #[test]
    fn text_on_accent_meets_wcag_aa_across_all_palettes_and_accents() {
        for style in ThemeStyle::all() {
            for kind in [ThemeKind::Light, ThemeKind::Dark, ThemeKind::Oled] {
                let p = Palette::for_theme(style, kind);
                let ink = p.text_on_accent();
                let ratio = contrast_ratio(relative_luminance(p.accent), relative_luminance(ink));
                assert!(
                    ratio >= 4.5,
                    "{style:?}/{kind:?}: text_on_accent contrast {ratio:.2} < 4.5 (accent {:?}, ink {:?})",
                    p.accent,
                    ink
                );
            }
        }
        // Extreme and mid-tone arbitrary Windows accents in both Light and Dark.
        for hex in [
            0x000000, 0xffffff, 0x00fffb, 0xffe600, 0x808080, 0x002060, 0xd13438, 0xf7630c,
            0x107c10, 0x60cdff, 0x005fb8,
        ] {
            for dark in [false, true] {
                let p = Palette::system_palette_with_accent(
                    dark,
                    WindowsAccent {
                        light_mode_accent: hex,
                        dark_mode_accent: hex,
                        base_accent: hex,
                        color_prevalence: false,
                    },
                );
                let ink = p.text_on_accent();
                let ratio = contrast_ratio(relative_luminance(p.accent), relative_luminance(ink));
                assert!(
                    ratio >= 4.5,
                    "accent #{hex:06x} (dark={dark}): text_on_accent contrast {ratio:.2} < 4.5"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn accent_watcher_notifies_on_registry_write_and_stops_cleanly() {
        use std::time::{Duration, Instant};
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCloseKey,
            RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
        };
        use windows::core::PCWSTR;

        let subkey = format!(r"Software\ScintillaTest\AccentWatch-{}", std::process::id());
        let wide_subkey: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_val: Vec<u16> = "Probe\0".encode_utf16().collect();

        let mut hkey = HKEY::default();
        // SAFETY: isolated test subkey under HKCU\Software\ScintillaTest.
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wide_subkey.as_ptr()),
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
        };
        assert!(status.is_ok(), "create test key: {status:?}");

        let watcher = AccentWatcher::spawn_keys(&[&subkey], false).expect("spawn watcher");
        let gen_counter = watcher.generation();
        assert_eq!(gen_counter.load(Ordering::Acquire), 0);

        let data: u32 = 42;
        // SAFETY: writing a 4-byte DWORD to the isolated test key.
        let write_status = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(wide_val.as_ptr()),
                Some(0),
                REG_DWORD,
                Some(&data.to_le_bytes()),
            )
        };
        assert!(write_status.is_ok(), "write test value: {write_status:?}");

        let deadline = Instant::now() + Duration::from_secs(2);
        while gen_counter.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            gen_counter.load(Ordering::Acquire) >= 1,
            "watcher must bump generation after registry write"
        );

        // Drop must signal the stop event and join promptly without hanging.
        drop(watcher);
        // SAFETY: close and delete only the isolated test key created above.
        unsafe {
            let _ = RegCloseKey(hkey);
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(wide_subkey.as_ptr()));
        }
    }
}
