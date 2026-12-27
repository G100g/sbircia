//! Translations, with gettext as in the other GNOME apps.
//!
//! Strings in the code are in English; translations live in `po/<lang>.po` and are installed as
//! `<localedir>/<lang>/LC_MESSAGES/sbircia.mo` (see `docs/src/translating.md`).
//!
//! The helpers with `_f` fill named placeholders, so a translation can move them around:
//! `gettext_f("{count} pages", &[("count", &n.to_string())])`.

use gettextrs::{bind_textdomain_codeset, bindtextdomain, dgettext, setlocale, textdomain, LocaleCategory};
use std::path::PathBuf;
use std::sync::OnceLock;

pub use gettextrs::{gettext, ngettext};

const DOMAIN: &str = "sbircia";

/// The decimal and thousands separators of the user's language, read once in `init`.
static DECIMAL_POINT: OnceLock<String> = OnceLock::new();
static THOUSANDS_SEP: OnceLock<String> = OnceLock::new();

/// Selects the user's language and the folder of the translations. Call once, before any UI.
pub fn init() {
    // SAFETY: called first thing in main, before any other thread exists.
    unsafe {
        setlocale(LocaleCategory::LcAll, "");
        // SAFETY: localeconv returns a pointer to static data, copied right away.
        let conv = libc::localeconv();
        if !conv.is_null() {
            let read = |p: *const libc::c_char| (!p.is_null()).then(|| std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned());
            if let Some(point) = read((*conv).decimal_point) {
                let _ = DECIMAL_POINT.set(point);
            }
            if let Some(sep) = read((*conv).thousands_sep) {
                let _ = THOUSANDS_SEP.set(sep);
            }
        }
    }
    let dir = locale_dir();
    // Errors only mean "no translations": the English strings are shown.
    let _ = bindtextdomain(DOMAIN, dir);
    let _ = bind_textdomain_codeset(DOMAIN, "UTF-8");
    let _ = textdomain(DOMAIN);
}

/// `$SBIRCIA_LOCALEDIR` (development), else `share/locale` beside the binary's `bin` folder:
/// `~/.local/bin/sbircia` reads `~/.local/share/locale`, `/usr/bin/sbircia` reads
/// `/usr/share/locale`.
fn locale_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("SBIRCIA_LOCALEDIR") {
        return dir.into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("share/locale")))
        .unwrap_or_else(|| PathBuf::from("/usr/share/locale"))
}

/// `gettext` with named placeholders: `{name}` in the message is replaced by its value.
pub fn gettext_f(msgid: &str, args: &[(&str, &str)]) -> String {
    fill(gettext(msgid), args)
}

/// A plural message whose `{n}` is the number itself, with thousands separators:
/// `ngettext_n("{n} word", "{n} words", 1234)` is "1,234 words" in English.
pub fn ngettext_n(msgid: &str, msgid_plural: &str, n: u64) -> String {
    ngettext_f(msgid, msgid_plural, plural_n(n), &[("n", &grouped(n))])
}

/// The number gettext picks a plural form with, for counts beyond `u32`: the same last six
/// digits, as GLib does.
pub fn plural_n(n: u64) -> u32 {
    u32::try_from(n).unwrap_or((n % 1_000_000 + 1_000_000) as u32)
}

/// `ngettext` with named placeholders, for messages that depend on a number.
pub fn ngettext_f(msgid: &str, msgid_plural: &str, n: u32, args: &[(&str, &str)]) -> String {
    fill(ngettext(msgid, msgid_plural, n), args)
}

/// A number with `digits` decimals, written with the user's decimal separator and a real minus
/// sign: `decimal(-9.84, 1)` is "−9,8" in Italian, "−9.8" in English.
pub fn decimal(value: f64, digits: usize) -> String {
    let s = format!("{value:.digits$}").replace('-', "−");
    match DECIMAL_POINT.get().map(String::as_str) {
        Some(point) if point != "." => s.replace('.', point),
        _ => s,
    }
}

/// The name of a language in the user's language: "it", "ita" or "it-IT" give "Italian"
/// ("Italiano" in Italian). Names and translations come from the iso-codes package, which GTK
/// depends on; an unknown code is returned as it is.
pub fn language_name(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code).to_ascii_lowercase();
    let name = (|| {
        let json = std::fs::read("/usr/share/iso-codes/json/iso_639-2.json").ok()?;
        let data: serde_json::Value = serde_json::from_slice(&json).ok()?;
        data["639-2"].as_array()?.iter().find_map(|l| {
            let matches = ["alpha_2", "alpha_3", "bibliographic"].iter().any(|k| l[k].as_str() == Some(base.as_str()));
            matches.then(|| l["name"].as_str().map(str::to_string)).flatten()
        })
    })();
    match name {
        // "Spanish; Castilian": the first name is enough.
        Some(name) => dgettext("iso_639-2", name).split(';').next().unwrap_or_default().trim().to_string(),
        None => code.to_string(),
    }
}

/// An integer with the thousands separator of the user's language: 1234567 is "1,234,567" in
/// English, "1.234.567" in Italian.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let sep = THOUSANDS_SEP.get().map_or("", String::as_str);
    if sep.is_empty() || digits.len() <= 3 {
        return digits;
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 * sep.len());
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push_str(sep);
        }
        out.push(c);
    }
    out
}

fn fill(mut s: String, args: &[(&str, &str)]) -> String {
    for (name, value) in args {
        s = s.replace(&format!("{{{name}}}"), value);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders() {
        assert_eq!(fill("{a} of {b}".into(), &[("a", "1"), ("b", "24")]), "1 of 24");
        assert_eq!(fill("{a} {a}".into(), &[("a", "x")]), "x x");
        assert_eq!(fill("no {x}".into(), &[]), "no {x}");
        assert_eq!(decimal(-9.84, 1), "−9.8");
        assert_eq!(grouped(1234567), "1234567"); // no separator before init
        assert_eq!(plural_n(5_000_000_001), 1_000_001);
    }

    #[test]
    fn languages() {
        assert_eq!(language_name("it"), "Italian");
        assert_eq!(language_name("en-US"), "English");
        assert_eq!(language_name("spa"), "Spanish");
        assert_eq!(language_name("xx-unknown"), "xx-unknown");
    }
}
