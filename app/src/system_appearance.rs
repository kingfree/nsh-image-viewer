// SPDX-License-Identifier: GPL-3.0-only
//! System appearance probes for workers: the installed font families and the
//! Windows accent color, read from the registry off the engine thread. The
//! parsing helpers are pure and unit-tested; the registry calls are thin
//! `cfg(windows)` wrappers that fall back gracefully (empty list / `None`).

use std::collections::HashSet;

/// Trailing style words stripped from a registry face name to recover its
/// family (`Arial Bold Italic` -> `Arial`). Weight names that are real family
/// names on Windows (`Medium`, `Black`, `Light` in `Franklin Gothic Book`,
/// `Semibold` in `Segoe UI Variable`) are kept unless they are a pure face
/// suffix; `Light`/`Semibold`/`Semilight` suffixes are stripped.
const STYLE_SUFFIXES: &[&str] = &[
    " bold italic",
    " bold oblique",
    " semibold italic",
    " semilight italic",
    " light italic",
    " italic",
    " oblique",
    " bold",
    " semibold",
    " semilight",
    " light",
    " regular",
];

fn strip_style_suffixes(name: &str) -> String {
    let mut current = name.trim().to_string();
    for _ in 0..4 {
        let lower = current.to_lowercase();
        let mut stripped = false;
        for suffix in STYLE_SUFFIXES {
            if lower.ends_with(suffix) && lower.len() > suffix.len() {
                let keep = lower.len() - suffix.len();
                // Keep the original casing of the remaining family name.
                current = current[..keep].trim().to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    current
}

fn is_style_word(word: &str) -> bool {
    matches!(
        word.trim().to_ascii_lowercase().as_str(),
        "regular" | "bold" | "italic" | "oblique" | "light" | "semibold" | "semilight" | "normal"
    )
}

/// Splits one `Fonts` registry value name into installed family names.
///
/// Registry entries look like `Arial (TrueType)`, `Arial Bold (TrueType)`,
/// `Cambria & Cambria Math (TrueType)`, `Microsoft YaHei Bold & Microsoft
/// YaHei UI Bold (TrueType)` or, for some third-party fonts, file-like names
/// such as `HarmonyOS_Sans_SC_Regular`. Bitmap alias entries with commas
/// (`Courier 10,12,15`) and vertical-writing `@` families are skipped.
pub fn normalize_font_value_name(raw: &str) -> Vec<String> {
    let trimmed = raw.trim().trim_end_matches(';').trim();
    let (base, marked) = match trimmed.rfind('(') {
        Some(open) if trimmed.ends_with(')') => (trimmed[..open].trim(), true),
        _ => (trimmed, false),
    };
    if base.is_empty() || base.contains(',') {
        return Vec::new();
    }
    let text = if marked {
        base.to_string()
    } else if base.contains('_') {
        base.replace('_', " ")
    } else if let Some((family, style)) = base.rsplit_once('-') {
        if is_style_word(style) {
            format!("{family} {style}")
        } else {
            base.to_string()
        }
    } else {
        base.to_string()
    };
    let mut out = Vec::new();
    for part in text.split('&') {
        let part = part.trim();
        if part.is_empty() || part.starts_with('@') {
            continue;
        }
        let family = strip_style_suffixes(part);
        if !family.is_empty() && !family.starts_with('@') {
            out.push(family);
        }
    }
    out
}

/// Normalizes, deduplicates (case-insensitively, first spelling wins) and
/// sorts font family names alphabetically.
pub fn normalize_font_names<I, S>(names: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in names {
        for family in normalize_font_value_name(raw.as_ref()) {
            let key = family.to_lowercase();
            if seen.insert(key) {
                out.push(family);
            }
        }
    }
    out.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
    out
}

/// `AccentColor` is stored as `0xAABBGGRR` (alpha, blue, green, red).
pub fn parse_accent_dword(value: u32) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        value & 0xff,
        (value >> 8) & 0xff,
        (value >> 16) & 0xff
    )
}

/// `ColorizationColor` is stored as `0xAARRGGBB`; the RGB channels are the
/// low 24 bits.
pub fn parse_colorization_dword(value: u32) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        (value >> 16) & 0xff,
        (value >> 8) & 0xff,
        value & 0xff
    )
}

/// Enumerates the installed font families (sorted, deduplicated). Blocking:
/// call on a worker thread (`nsh_core::element::blocking`).
pub fn enumerate_system_fonts() -> Vec<String> {
    #[cfg(windows)]
    {
        normalize_font_names(win::font_value_names())
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Reads the Windows accent color as `#rrggbb`: `HKCU\Software\Microsoft\
/// Windows\DWM\AccentColor` (`0xAABBGGRR`), else `ColorizationColor`
/// (`0xAARRGGBB`). Blocking: call on a worker thread.
pub fn read_system_accent_hex() -> Option<String> {
    #[cfg(windows)]
    {
        if let Some(value) = win::dwm_dword("AccentColor")
            && value != 0
        {
            return Some(parse_accent_dword(value));
        }
        win::dwm_dword("ColorizationColor")
            .filter(|value| *value != 0)
            .map(parse_colorization_dword)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RRF_RT_REG_DWORD,
        RegCloseKey, RegEnumValueW, RegGetValueW, RegOpenKeyExW,
    };
    use windows::core::{PCWSTR, PWSTR};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Value names of `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts`.
    pub fn font_value_names() -> Vec<String> {
        let subkey = wide("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts");
        unsafe {
            let mut key = HKEY(std::ptr::null_mut());
            // Prefer the 64-bit view so 64-bit-only fonts show up in any host.
            let mut rc = RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                None,
                KEY_READ | KEY_WOW64_64KEY,
                &mut key,
            );
            if rc != ERROR_SUCCESS {
                rc = RegOpenKeyExW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(subkey.as_ptr()),
                    None,
                    KEY_READ,
                    &mut key,
                );
            }
            if rc != ERROR_SUCCESS {
                return Vec::new();
            }
            let mut names = Vec::new();
            let mut buf = vec![0u16; 512];
            let mut index = 0u32;
            loop {
                let mut len = buf.len() as u32;
                let rc = RegEnumValueW(
                    key,
                    index,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                );
                if rc == ERROR_NO_MORE_ITEMS || index >= 8192 {
                    break;
                }
                if (rc == ERROR_SUCCESS || rc == ERROR_MORE_DATA) && (len as usize) <= buf.len() {
                    names.push(String::from_utf16_lossy(&buf[..len as usize]));
                }
                index += 1;
            }
            let _ = RegCloseKey(key);
            names
        }
    }

    /// A `REG_DWORD` under `HKCU\Software\Microsoft\Windows\DWM`.
    pub fn dwm_dword(value: &str) -> Option<u32> {
        let subkey = wide("Software\\Microsoft\\Windows\\DWM");
        let name = wide(value);
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        unsafe {
            let rc = RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut data as *mut u32 as *mut core::ffi::c_void),
                Some(&mut size),
            );
            (rc == ERROR_SUCCESS && size == 4).then_some(data)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_face_names_collapse_to_families() {
        assert_eq!(
            normalize_font_value_name("Arial (TrueType)"),
            vec!["Arial".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Arial Bold (TrueType)"),
            vec!["Arial".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Arial Bold Italic (TrueType)"),
            vec!["Arial".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Cambria & Cambria Math (TrueType)"),
            vec!["Cambria".to_string(), "Cambria Math".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Microsoft YaHei Bold & Microsoft YaHei UI Bold (TrueType)"),
            vec!["Microsoft YaHei".to_string(), "Microsoft YaHei UI".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Segoe UI Semibold Italic (TrueType)"),
            vec!["Segoe UI".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Calibri Light Italic (TrueType)"),
            vec!["Calibri".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Cascadia Code Regular (TrueType)"),
            vec!["Cascadia Code".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Noto Sans SC (TrueType)"),
            vec!["Noto Sans SC".to_string()]
        );
        // Real family names that merely contain a weight word stay intact.
        assert_eq!(
            normalize_font_value_name("Franklin Gothic Medium (TrueType)"),
            vec!["Franklin Gothic Medium".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Arial Black (TrueType)"),
            vec!["Arial Black".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("Yu Gothic Medium & Yu Gothic UI Regular (TrueType)"),
            vec!["Yu Gothic Medium".to_string(), "Yu Gothic UI".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("BIZ UDGothic & BIZ UDPGothic (TrueType);"),
            vec!["BIZ UDGothic".to_string(), "BIZ UDPGothic".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("HarmonyOS_Sans_SC_Regular"),
            vec!["HarmonyOS Sans SC".to_string()]
        );
        assert_eq!(
            normalize_font_value_name("NanumGothic-Bold"),
            vec!["NanumGothic".to_string()]
        );
        // Vertical-writing families and bitmap aliases are skipped.
        assert!(normalize_font_value_name("@SimSun (TrueType);").is_empty());
        assert!(normalize_font_value_name("Courier 10,12,15").is_empty());
        assert!(normalize_font_value_name("").is_empty());
    }

    #[test]
    fn normalization_dedupes_case_insensitively_and_sorts() {
        let list = normalize_font_names([
            "Segoe UI Bold (TrueType)",
            "Arial (TrueType)",
            "arial (TrueType)",
            "Consolas Italic (TrueType)",
            "segoe ui (TrueType)",
            "Consolas (TrueType)",
        ]);
        assert_eq!(list, vec!["Arial", "Consolas", "Segoe UI"]);
        assert!(normalize_font_names(Vec::<String>::new()).is_empty());
    }

    #[test]
    fn accent_dwords_decode_to_hex() {
        // 0xAABBGGRR: Windows accent 0xffbe7911 -> #1179be.
        assert_eq!(parse_accent_dword(0xffbe7911), "#1179be");
        assert_eq!(parse_accent_dword(0xff0067c0), "#c06700");
        // 0xAARRGGBB: ColorizationColor 0xc40078d4 -> #0078d4.
        assert_eq!(parse_colorization_dword(0xc40078d4), "#0078d4");
    }

    #[test]
    #[ignore = "reads the real machine registry"]
    fn real_machine_probe() {
        let fonts = enumerate_system_fonts();
        println!("fonts: {} e.g. {:?}", fonts.len(), &fonts[..fonts.len().min(12)]);
        assert!(fonts.iter().any(|f| f.eq_ignore_ascii_case("Consolas")));
        assert!(fonts.iter().any(|f| f.eq_ignore_ascii_case("Segoe UI")));
        println!("system accent: {:?}", read_system_accent_hex());
    }
}