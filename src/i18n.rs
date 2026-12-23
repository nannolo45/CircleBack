//! The language CircleBack speaks. Texts go through `tr!` (plain) and `trf!`
//! (like `format!`); the translations are in `lang/strings.txt`, see
//! `i18n-macro` for how they are written.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

// The macros read this file; naming it here makes cargo rebuild when it changes.
const _: &str = include_str!("../lang/strings.txt");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Lang {
    En,
    De,
    Ru,
    It,
}

/// The choice in Settings.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum LangChoice {
    /// The language of Windows or the desktop, English if it isn't one of ours.
    #[default]
    System,
    English,
    German,
    Russian,
    Italian,
}

impl LangChoice {
    pub const ALL: [LangChoice; 5] =
        [LangChoice::System, LangChoice::English, LangChoice::German, LangChoice::Italian, LangChoice::Russian];

    /// Languages go by their own names, so anyone can find theirs.
    pub fn label(self) -> &'static str {
        match self {
            LangChoice::System => if cfg!(windows) { tr!("Match Windows") } else { tr!("Match system") },
            LangChoice::English => "English",
            LangChoice::German => "Deutsch",
            LangChoice::Russian => "Русский",
            LangChoice::Italian => "Italiano",
        }
    }

    pub fn lang(self) -> Lang {
        match self {
            LangChoice::System => system(),
            LangChoice::English => Lang::En,
            LangChoice::German => Lang::De,
            LangChoice::Russian => Lang::Ru,
            LangChoice::Italian => Lang::It,
        }
    }
}

static LANG: AtomicU8 = AtomicU8::new(Lang::En as u8);

pub fn lang() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::De,
        2 => Lang::Ru,
        3 => Lang::It,
        _ => Lang::En,
    }
}

pub fn set(l: Lang) {
    LANG.store(l as u8, Ordering::Relaxed);
}

/// The language of a code such as "de_AT.UTF-8" or "ru-RU".
fn from_code(code: &str) -> Option<Lang> {
    match code.split(['_', '-', '.', '@']).next().unwrap_or("").to_ascii_lowercase().as_str() {
        "en" => Some(Lang::En),
        "de" => Some(Lang::De),
        "ru" => Some(Lang::Ru),
        "it" => Some(Lang::It),
        _ => None,
    }
}

/// The language Windows shows its own texts in.
#[cfg(windows)]
fn system() -> Lang {
    use windows::Win32::Globalization::GetUserDefaultUILanguage;
    // The low 10 bits are the language, the rest its regional variant.
    match unsafe { GetUserDefaultUILanguage() } & 0x3ff {
        0x07 => Lang::De,
        0x19 => Lang::Ru,
        0x10 => Lang::It,
        _ => Lang::En,
    }
}

#[cfg(not(windows))]
fn system() -> Lang {
    from_env(|k| std::env::var(k).ok())
}

/// The way gettext does it: LC_ALL, LC_MESSAGES or LANG name the language, and
/// LANGUAGE may list others to try first (unless the first says "C").
#[cfg_attr(windows, allow(dead_code))]
fn from_env(var: impl Fn(&str) -> Option<String>) -> Lang {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter().find_map(|k| var(k).filter(|v| !v.is_empty())).unwrap_or_default();
    if locale.is_empty() || locale == "POSIX" || locale.split('.').next() == Some("C") {
        return Lang::En;
    }
    let list = var("LANGUAGE").unwrap_or_default();
    list.split(':').find_map(from_code).or_else(|| from_code(&locale)).unwrap_or(Lang::En)
}

/// The form of a word that goes with a number: one and many, or for Russian
/// one (1, 21), few (2-4, 22-24) and many. Used by `trf!`.
pub fn plural(n: &impl std::fmt::Display, forms: &[&'static str]) -> &'static str {
    // Numbers may come grouped ("1.234"): only the digits count.
    let digits: Vec<u8> = n.to_string().bytes().filter(u8::is_ascii_digit).map(|d| d - b'0').collect();
    let last = digits.last().copied().unwrap_or(0);
    let tens = digits.len().checked_sub(2).map_or(0, |i| digits[i]);
    match forms {
        [one, few, many] => match last {
            _ if tens == 1 => many,
            1 => one,
            2..=4 => few,
            _ => many,
        },
        [one, many] => if digits == [1] { one } else { many },
        _ => forms.first().copied().unwrap_or(""),
    }
}

/// "1 file", "12 files".
pub fn files(n: u64) -> String {
    if n == 1 { tr!("1 file").to_owned() } else { trf!("{n} files") }
}

/// "1 item", "12 items".
pub fn items(n: usize) -> String {
    if n == 1 { tr!("1 item").to_owned() } else { trf!("{n} items") }
}

/// A number with the language's decimal mark.
pub fn decimal(s: String) -> String {
    if lang() == Lang::En { s } else { s.replace('.', ",") }
}

/// "Dec 6" and "Mar 2024": the short name of a month, 1 to 12.
pub fn month(m: i8) -> &'static str {
    const NAMES: [[&str; 12]; 4] = [
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
        ["Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sep.", "Okt.", "Nov.", "Dez."],
        ["янв.", "фев.", "мар.", "апр.", "мая", "июн.", "июл.", "авг.", "сен.", "окт.", "ноя.", "дек."],
        ["gen", "feb", "mar", "apr", "mag", "giu", "lug", "ago", "set", "ott", "nov", "dic"],
    ];
    NAMES[lang() as usize][(m - 1).clamp(0, 11) as usize]
}

/// The name of a color in `theme::ACCENTS` or `theme::FOLDER_COLORS`.
pub fn color(name: &'static str) -> &'static str {
    match name {
        "Teal" => tr!("Teal"),
        "Amber" => tr!("Amber"),
        "Blue" => tr!("Blue"),
        "Violet" => tr!("Violet"),
        "Red" => tr!("Red"),
        "Lime" => tr!("Lime"),
        "Orange" => tr!("Orange"),
        "Green" => tr!("Green"),
        "Purple" => tr!("Purple"),
        "Pink" => tr!("Pink"),
        "Gray" => tr!("Gray"),
        n => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plural_forms() {
        let ru = |n: u32| plural(&n, &["файл", "файла", "файлов"]);
        for n in [1, 21, 101, 1001] {
            assert_eq!(ru(n), "файл", "{n}");
        }
        for n in [2, 3, 4, 22, 104] {
            assert_eq!(ru(n), "файла", "{n}");
        }
        for n in [0, 5, 11, 12, 14, 20, 111, 212] {
            assert_eq!(ru(n), "файлов", "{n}");
        }
        let de = |n: u32| plural(&n, &["Datei", "Dateien"]);
        assert_eq!([de(0), de(1), de(2), de(21), de(11)], ["Dateien", "Datei", "Dateien", "Dateien", "Dateien"]);
        assert_eq!(plural(&"1.234.001", &["файл", "файла", "файлов"]), "файл");
    }

    #[test]
    fn language_from_the_environment() {
        let with = |vars: &[(&str, &str)]| from_env(|k| vars.iter().find(|v| v.0 == k).map(|v| v.1.to_owned()));
        assert_eq!(with(&[]), Lang::En);
        assert_eq!(with(&[("LANG", "it_IT.UTF-8")]), Lang::It);
        assert_eq!(with(&[("LANG", "de_AT.UTF-8"), ("LC_ALL", "ru_RU")]), Lang::Ru);
        assert_eq!(with(&[("LANG", "fr_FR.UTF-8"), ("LANGUAGE", "fr:de:en")]), Lang::De);
        assert_eq!(with(&[("LANG", "fr_FR.UTF-8")]), Lang::En);
        assert_eq!(with(&[("LANG", "C.UTF-8"), ("LANGUAGE", "de")]), Lang::En);
    }

    /// Texts nobody uses any more should leave the list.
    #[test]
    fn every_translation_is_used() {
        fn sources(dir: &std::path::Path, out: &mut String) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    sources(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push_str(&std::fs::read_to_string(p).unwrap());
                }
            }
        }
        let mut src = String::new();
        sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut src);
        // Both sides without the ways a source file can spell a text.
        let plain = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).collect::<String>();
        let src = plain(&src.replace("\\n", "").replace("\\u{201c}", "").replace("\\u{201d}", "").replace("\\u{2026}", "").replace("\\u{b7}", ""));
        for line in include_str!("../lang/strings.txt").lines() {
            if line.is_empty() || line.starts_with(['\t', '#']) {
                continue;
            }
            assert!(src.contains(&plain(&line.replace("\\n", "").replace("\\s", ""))), "not used in the app: {line}");
        }
    }
}
