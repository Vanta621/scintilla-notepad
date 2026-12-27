//! Theme palettes: Style (Default / Lagoon) × Mode (Light / Dark / OLED)
//! tokens. Style and mode are independent axes; `Palette::for_theme`
//! resolves the combination.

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
    #[default]
    System,
}

impl ThemeStyle {
    pub fn all() -> [Self; 3] {
        [Self::Scintilla, Self::Lagoon, Self::System]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Scintilla => "Scintilla",
            Self::Lagoon => "Lagoon",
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

impl Palette {
    pub fn current_line_fill(self) -> Rgba {
        self.current_line.unwrap_or(Rgba {
            a: 0.06,
            ..self.text
        })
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
            (ThemeStyle::Scintilla, ThemeKind::Dark) => Self {
                bg: rgb(0x161618),
                panel: rgb(0x101012),
                card: rgb(0x202023),
                active_card: rgb(0x28282c),
                menu: rgb(0x1c1c1f),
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
                ThemeStyle::System
            ]
        );
        assert_eq!(ThemeStyle::Scintilla.label(), "Scintilla");
        assert!(ThemeStyle::Scintilla.supports_oled());
        assert!(ThemeStyle::Lagoon.supports_oled());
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
}
