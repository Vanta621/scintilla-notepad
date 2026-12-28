//! Installed Windows font families via GDI `EnumFontFamiliesExW`,
//! merged with reliable defaults. Cached by the caller.

/// Filter one enumerated GDI face down to a usable text family.
/// Vertical (`@`-prefixed) faces, symbol charsets and legacy raster or
/// vector fonts are not text families.
fn usable_family(name: &str, symbol_charset: bool, truetype: bool) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('@') || symbol_charset || !truetype {
        return None;
    }
    Some(name.to_owned())
}

fn same_family(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Merge enumerated families with the reliable defaults, dedupe
/// case-insensitively, and sort alphabetically so the picker is stable
/// and readable (GDI enumerates in an arbitrary face order).
fn assemble_families(enumerated: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut families: Vec<String> = Vec::new();
    for name in enumerated
        .into_iter()
        .chain(DEFAULT_FAMILIES.iter().map(|s| (*s).to_owned()))
    {
        if !families.iter().any(|f| same_family(f, &name)) {
            families.push(name);
        }
    }
    families.sort_by_key(|a| a.to_lowercase());
    families
}

pub const DEFAULT_FAMILIES: &[&str] = &[
    "IBM Plex Mono",
    "DM Sans",
    "Fraunces",
    "Consolas",
    "Cascadia Mono",
    "Cascadia Code",
    "Courier New",
    "Lucida Console",
    "Segoe UI",
    "Calibri",
    "Arial",
    "Times New Roman",
    "Georgia",
];

#[cfg(windows)]
pub fn installed_families() -> Vec<String> {
    use windows::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, SYMBOL_CHARSET,
        TRUETYPE_FONTTYPE,
    };

    #[allow(non_snake_case)]
    unsafe extern "system" fn enum_callback(
        lpelfe: *const LOGFONTW,
        _lpntme: *const windows::Win32::Graphics::Gdi::TEXTMETRICW,
        font_type: u32,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> i32 {
        // SAFETY: GDI passes a LOGFONTW valid for this callback (null is
        // rejected), and lparam is the Vec that installed_families lends to the
        // synchronous enumeration, with no other access while it runs.
        unsafe {
            if lpelfe.is_null() {
                return 0;
            }
            let names = &mut *(lparam.0 as *mut Vec<String>);
            let face = &(*lpelfe).lfFaceName;
            let name = String::from_utf16_lossy(face)
                .trim_end_matches('\0')
                .to_owned();
            if let Some(name) = usable_family(
                &name,
                (*lpelfe).lfCharSet == SYMBOL_CHARSET,
                font_type & TRUETYPE_FONTTYPE != 0,
            ) {
                names.push(name);
            }
            1
        }
    }

    let mut families: Vec<String> = Vec::new();
    // SAFETY: the screen DC is released before the block ends; logfont and
    // families outlive EnumFontFamiliesExW, which calls back synchronously.
    unsafe {
        let hdc = GetDC(None);
        if !hdc.is_invalid() {
            let logfont = LOGFONTW {
                lfCharSet: DEFAULT_CHARSET,
                ..Default::default()
            };
            EnumFontFamiliesExW(
                hdc,
                &logfont,
                Some(enum_callback),
                windows::Win32::Foundation::LPARAM(&mut families as *mut Vec<String> as isize),
                0,
            );
            let _ = ReleaseDC(None, hdc);
        }
    }

    assemble_families(families)
}

#[cfg(not(windows))]
pub fn installed_families() -> Vec<String> {
    assemble_families(std::iter::empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unusable_faces_are_filtered() {
        assert_eq!(usable_family("@Segoe UI", false, true), None);
        assert_eq!(usable_family("Marlett", true, true), None);
        assert_eq!(usable_family("Wingdings", true, true), None);
        assert_eq!(usable_family("Roman", false, false), None);
        assert_eq!(usable_family("Script", false, false), None);
        assert_eq!(
            usable_family("  Consolas ", false, true),
            Some("Consolas".to_owned())
        );
        assert_eq!(usable_family("", false, true), None);
    }

    #[test]
    fn families_merge_defaults_dedupe_and_sort() {
        let families = assemble_families(vec![
            "consolas".to_owned(),
            "Segoe UI".to_owned(),
            "marlett".to_owned(),
            "Arial".to_owned(),
        ]);
        assert!(
            families
                .windows(2)
                .all(|w| w[0].to_lowercase() <= w[1].to_lowercase()),
            "not sorted: {families:?}"
        );
        assert_eq!(
            families
                .iter()
                .filter(|f| f.eq_ignore_ascii_case("consolas"))
                .count(),
            1,
            "default merged case-insensitively: {families:?}"
        );
        assert_eq!(
            families
                .iter()
                .filter(|f| f.eq_ignore_ascii_case("segoe ui"))
                .count(),
            1
        );
        for def in DEFAULT_FAMILIES {
            assert!(
                families.iter().any(|f| f.eq_ignore_ascii_case(def)),
                "missing default {def}: {families:?}"
            );
        }
    }
}
