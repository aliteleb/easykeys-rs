//! The interface language. Texts in the .slint files use `@tr("…")`; texts
//! made in Rust use `tr("…")` / `trf!("… {} …", x)`. Both read the same
//! translation file, lang/<code>/LC_MESSAGES/inputforge.po (built in).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

static ARABIC: AtomicBool = AtomicBool::new(false);

/// The languages offered, as saved in Settings.UiLanguage, with their codes.
pub const LANGUAGES: [(&str, &str); 2] = [("English", "en"), ("Arabic", "ar")];

fn arabic() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(|| parse_po(include_str!("../lang/ar/LC_MESSAGES/inputforge.po")))
}

/// Reads msgid / msgstr pairs (no contexts or plurals).
fn parse_po(text: &str) -> HashMap<String, String> {
    fn unquote(s: &str) -> String {
        let s = s.trim();
        let s = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s);
        let mut out = String::new();
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(o) => out.push(o),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    }
    let mut map = HashMap::new();
    let (mut id, mut s, mut field) = (String::new(), String::new(), 0);
    let mut flush = |id: &mut String, s: &mut String| {
        if !id.is_empty() && !s.is_empty() {
            map.insert(std::mem::take(id), std::mem::take(s));
        }
        id.clear();
        s.clear();
    };
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut s);
            id = unquote(rest);
            field = 1;
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            s = unquote(rest);
            field = 2;
        } else if line.starts_with('"') {
            match field {
                1 => id.push_str(&unquote(line)),
                2 => s.push_str(&unquote(line)),
                _ => {}
            }
        } else if line.is_empty() || line.starts_with('#') {
            field = 0;
        }
    }
    flush(&mut id, &mut s);
    map
}

/// Uses this language from now on: "en" or "ar". Call on the UI thread.
pub fn set(code: &str) {
    ARABIC.store(code == "ar", Ordering::Relaxed);
    if let Err(e) = slint::select_bundled_translation(if code == "ar" { "ar" } else { "" }) {
        crate::log::warn(&format!("language {code}: {e:?}"));
    }
}

/// The language Windows is shown in, when we have it ("ar"), else "en".
pub fn system() -> &'static str {
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    if lang & 0x3FF == 0x01 { "ar" } else { "en" }
}

pub fn is_arabic() -> bool {
    ARABIC.load(Ordering::Relaxed)
}

/// The text in the current language (as it is when there's no translation).
pub fn tr(s: &str) -> String {
    if is_arabic()
        && let Some(t) = arabic().get(s)
    {
        return t.clone();
    }
    s.to_string()
}

/// A count in Arabic grammar: forms for 0, 1, 2, 3-10 and 11+ ("{}" = n).
/// Returns None in English (use the English text then).
pub fn ar_count(n: usize, forms: [&str; 5]) -> Option<String> {
    if !is_arabic() {
        return None;
    }
    let f = match n {
        0 => forms[0],
        1 => forms[1],
        2 => forms[2],
        3..=10 => forms[3],
        _ => forms[4],
    };
    Some(format!("\u{200F}{}", f.replace("{}", &n.to_string())))
}

/// Marks a text kept in a table for translation; it is shown with `tr(text)`.
/// (scripts/check_tr.py finds texts by these markers.)
pub const fn mark(s: &'static str) -> &'static str {
    s
}

/// `tr` with `{}` filled in order: `trf!("Saved {} macros", n)`.
#[macro_export]
macro_rules! trf {
    ($s:expr $(, $a:expr)* $(,)?) => {{
        #[allow(unused_mut)]
        let mut out = $crate::i18n::tr($s);
        $( out = out.replacen("{}", &$a.to_string(), 1); )*
        out
    }};
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_po() {
        let m = super::parse_po("msgid \"\"\nmsgstr \"header\"\n\nmsgid \"Save\"\nmsgstr \"حفظ\"\n\nmsgid \"A \\\"b\\\"\"\nmsgstr \"\"\n\"ج\"\n");
        assert_eq!(m.get("Save").map(String::as_str), Some("حفظ"));
        assert_eq!(m.get("A \"b\"").map(String::as_str), Some("ج"));
        assert!(!m.contains_key(""));
    }
}
