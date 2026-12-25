// SPDX-License-Identifier: GPL-3.0-only
//! Locale selection and switching.
//!
//! The upstream `locales/{en,zh-CN,zh-TW,zh-HK}.yaml` files are compiled in
//! by `rust_i18n::i18n!("../locales", fallback = "en")` at the crate root
//! (`lib.rs`), exactly as upstream did. `apply_locale` also tells NSH's own
//! i18n (framework menus, dialogs) about the same language.

use nsh_core::element::Signal;

/// The four locales upstream ships: (rust-i18n tag, label i18n key).
pub const LOCALES: &[(&str, &str)] = &[
    ("en", "lang.en"),
    ("zh-CN", "lang.zh_cn"),
    ("zh-TW", "lang.zh_tw"),
    ("zh-HK", "lang.zh_hk"),
];

/// Picks one of the shipped locale tags for a system/app locale tag
/// (`zh-CN`, `zh_Hans_CN`, `en-GB`, ...), falling back to English.
pub fn pick_locale(preferred: &str) -> &'static str {
    let wanted = preferred.trim();
    if let Some((tag, _)) = LOCALES
        .iter()
        .find(|(tag, _)| tag.eq_ignore_ascii_case(wanted))
    {
        return tag;
    }
    let lower = wanted.replace('_', "-").to_ascii_lowercase();
    if lower == "zh" || lower.starts_with("zh-") {
        if lower.contains("hk") {
            return "zh-HK";
        }
        if lower.contains("tw") || lower.contains("hant") {
            return "zh-TW";
        }
        return "zh-CN";
    }
    if lower == "en" || lower.starts_with("en-") {
        return "en";
    }
    "en"
}

/// The locale of the system NSH runs on, mapped to a shipped tag.
pub fn system_locale() -> &'static str {
    pick_locale(nsh_core::element::locale().as_str())
}

/// Switches the app's text to `tag`, both for rust-i18n (our `t!` calls)
/// and for NSH's built-in i18n. Returns the shipped tag it resolved to.
pub fn apply_locale(tag: &str) -> &'static str {
    let tag = pick_locale(tag);
    rust_i18n::set_locale(tag);
    if let Some(locale) = nsh_core::platform::Locale::parse(tag) {
        nsh_core::i18n::set_locale(Some(locale));
    }
    tag
}

/// Reads a locale signal and looks `key` up in that language. Call inside a
/// view closure to make the text follow language switches.
pub fn tr(locale: &Signal<&'static str>, key: &str) -> String {
    let _ = locale.get();
    rust_i18n::t!(key).into_owned()
}

/// Serialises tests that switch the process-wide rust-i18n locale.
#[cfg(test)]
pub(crate) static LOCALE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_system_tags_pick_a_shipped_locale() {
        assert_eq!(pick_locale("en"), "en");
        assert_eq!(pick_locale("en-US"), "en");
        assert_eq!(pick_locale("zh-CN"), "zh-CN");
        assert_eq!(pick_locale("zh-Hans-CN"), "zh-CN");
        assert_eq!(pick_locale("zh_TW"), "zh-TW");
        assert_eq!(pick_locale("zh-Hant-TW"), "zh-TW");
        assert_eq!(pick_locale("zh-HK"), "zh-HK");
        assert_eq!(pick_locale("zh-Hant-HK"), "zh-HK");
        assert_eq!(pick_locale("fr-FR"), "en");
        assert_eq!(pick_locale(""), "en");
    }

    #[test]
    fn screens_locale_keys_exist_in_all_shipped_locales() {
        let _guard = LOCALE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for (tag, _) in LOCALES {
            rust_i18n::set_locale(tag);
            for key in [
                "settings.title",
                "library.choose_folder",
                "library.refresh",
                "library.scanning",
                "goto.err.out_of_range",
                "context_menu.add_custom",
                "about.license_notice",
                "drop.hint",
                "drop.hint_sub",
                "drop.unsupported",
            ] {
                let text = rust_i18n::t!(key).into_owned();
                assert_ne!(text, key, "missing {key} in {tag}");
            }
        }
        rust_i18n::set_locale("en");
    }

    #[test]
    fn locale_files_are_compiled_in() {
        let _guard = LOCALE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        rust_i18n::set_locale("en");
        assert_eq!(rust_i18n::t!("app.title"), "Simple Image Viewer");
        rust_i18n::set_locale("zh-CN");
        assert_eq!(rust_i18n::t!("app.title"), "简易图片查看器");
        rust_i18n::set_locale("en");
    }
}
