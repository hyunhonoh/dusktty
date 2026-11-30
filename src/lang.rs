//! The words dusktty shows, in the language chosen (`language`, or the Mac's own
//! when it is empty). Each language is a JSON file of key → text in `lang/`; a key a
//! file lacks is shown in English. More languages can be dropped in as
//! `~/.config/dusktty/lang/<code>.json` without a new build.
//!
//! `t!("key")` is the text; `t!("key", name = value)` fills in `{name}`.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

const ENGLISH: &str = include_str!("../lang/en.json");
const KOREAN: &str = include_str!("../lang/ko.json");

/// The languages built in, by code, each named in itself, as the settings list them.
pub const BUILT_IN: &[(&str, &str)] = &[("ko", "한국어"), ("en", "English")];

type Table = HashMap<String, &'static str>;

/// The language in use: its code and its texts.
static CURRENT: RwLock<Option<(String, &'static Table)>> = RwLock::new(None);

fn parse(json: &str) -> Table {
    let texts: HashMap<String, String> = serde_json::from_str(json).unwrap_or_default();
    // Kept for the life of the app: a table is made once per language used.
    texts.into_iter().map(|(key, text)| (key, &*Box::leak(text.into_boxed_str()))).collect()
}

fn english() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| parse(ENGLISH))
}

fn korean() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| parse(KOREAN))
}

/// A language pack the user added.
fn pack(code: &str) -> Option<String> {
    let safe = !code.is_empty() && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    let path = crate::config::user_config_dir()?.join("lang").join(format!("{code}.json"));
    safe.then(|| std::fs::read_to_string(path).ok()).flatten()
}

/// Uses the language `setting` names: a code (`ko`, `en`, `ko-KR`), or empty for the
/// Mac's. Returns whether that changed the language.
pub fn set(setting: &str) -> bool {
    let code = resolve(setting);
    let mut current = CURRENT.write().unwrap_or_else(|e| e.into_inner());
    if current.as_ref().is_some_and(|(c, _)| *c == code) {
        return false;
    }
    let table = match code.as_str() {
        "en" => english(),
        "ko" => korean(),
        other => pack(other).map(|text| &*Box::leak(Box::new(parse(&text)))).unwrap_or_else(english),
    };
    *current = Some((code, table));
    true
}

/// The code of the language a setting comes to: built in or packed, else English.
fn resolve(setting: &str) -> String {
    let setting = setting.trim();
    let wanted = if setting.is_empty() { system_language() } else { setting.to_string() };
    let code = wanted.split(['-', '_', '.']).next().unwrap_or_default().to_ascii_lowercase();
    if BUILT_IN.iter().any(|(c, _)| *c == code) || pack(&code).is_some() {
        code
    } else {
        "en".into()
    }
}

/// The language the Mac is set to, first in its list (`ko-KR`).
#[cfg(target_os = "macos")]
#[allow(unexpected_cfgs)] // objc 0.2's msg_send! checks a cfg that no longer exists
fn system_language() -> String {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};
    unsafe {
        let languages: *mut Object = msg_send![class!(NSLocale), preferredLanguages];
        let first: *mut Object = if languages.is_null() { languages } else { msg_send![languages, firstObject] };
        if first.is_null() {
            return String::new();
        }
        let text: *const std::ffi::c_char = msg_send![first, UTF8String];
        if text.is_null() {
            return String::new();
        }
        std::ffi::CStr::from_ptr(text).to_string_lossy().into_owned()
    }
}

/// Windows' display language (`ko-KR`).
#[cfg(windows)]
fn system_language() -> String {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultLocaleName(name: *mut u16, length: i32) -> i32;
    }
    let mut name = [0u16; 85];
    // SAFETY: the buffer and its length match; the result counts the ending NUL.
    let written = unsafe { GetUserDefaultLocaleName(name.as_mut_ptr(), name.len() as i32) };
    String::from_utf16_lossy(&name[..(written.max(1) - 1) as usize])
}

#[cfg(not(any(target_os = "macos", windows)))]
fn system_language() -> String {
    std::env::var("LC_ALL").or_else(|_| std::env::var("LANG")).unwrap_or_default()
}

/// The code of the language in use.
pub fn code() -> String {
    CURRENT.read().unwrap_or_else(|e| e.into_inner()).as_ref().map_or_else(|| "en".into(), |(c, _)| c.clone())
}

/// The text for `key` in the language in use, else in English, else the key itself.
pub fn text(key: &'static str) -> &'static str {
    let current = CURRENT.read().unwrap_or_else(|e| e.into_inner()).as_ref().map(|(_, table)| *table);
    current.and_then(|t| t.get(key).copied()).or_else(|| english().get(key).copied()).unwrap_or(key)
}

/// `text` with each `{name}` replaced by its value.
pub fn fill(text: &str, values: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = text.to_string();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), &value.to_string());
    }
    out
}

/// `t!("key")`, or `t!("key", name = value, ...)` to fill in `{name}`.
macro_rules! t {
    ($key:literal) => {
        $crate::lang::text($key)
    };
    // In a statement of its own, so the borrowed values are let go before an `.await`.
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        let filled = $crate::lang::fill($crate::lang::text($key), &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+]);
        filled
    }};
}
pub(crate) use t;

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key the code uses, as written in `t!("...")`.
    fn keys_in_code() -> Vec<String> {
        let mut keys = Vec::new();
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap().flatten() {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            for (at, found) in text.match_indices("t!(\"") {
                // Not the end of `format!(`, `print!(` and the like.
                if text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let rest = &text[at + found.len()..];
                if let Some(end) = rest.find('"') {
                    keys.push(rest[..end].to_string());
                }
            }
        }
        keys.retain(|k| k != "key" && k != "...");
        keys.sort();
        keys.dedup();
        keys
    }

    fn placeholders(text: &str) -> Vec<&str> {
        let mut found: Vec<&str> = text.split('{').skip(1).filter_map(|p| p.split_once('}').map(|(name, _)| name)).collect();
        found.sort();
        found
    }

    #[test]
    fn every_language_has_every_key() {
        let (en, ko) = (english(), korean());
        assert!(!en.is_empty() && !ko.is_empty(), "the JSON files read");
        for key in keys_in_code() {
            assert!(en.contains_key(&key), "en.json lacks {key}");
            assert!(ko.contains_key(&key), "ko.json lacks {key}");
        }
        for (key, text) in en {
            let other = ko.get(key).unwrap_or_else(|| panic!("ko.json lacks {key}"));
            assert_eq!(placeholders(text), placeholders(other), "{key}: the same {{names}} in both");
        }
        assert_eq!(en.len(), ko.len(), "ko.json has keys en.json doesn't");
    }

    #[test]
    fn filling_in() {
        assert_eq!(fill("{name} to {place}", &[("name", &"a"), ("place", &3)]), "a to 3");
        assert_eq!(resolve("ko-KR"), "ko");
        assert_eq!(resolve("en_US.UTF-8"), "en");
        assert_eq!(resolve("xx"), "en");
    }
}
