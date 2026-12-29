//! Smart filter for the search box and type-to-filter.
//!
//! Plain words must all appear in the name. Recognised tokens narrow further:
//! `ext:rs,toml`  `type:image|video|audio|doc|code|archive|program|folder|file`
//! `size:>10MB` (also `<`, `>=`, `<=`, `=`)  `date:today|yesterday|week|month|year|2026|2026-11|2026-11-30`

use std::time::{Duration, SystemTime};

use crate::fs::Entry;

#[derive(Clone, Debug, PartialEq)]
enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

#[derive(Clone, Debug, PartialEq)]
enum Term {
    Word(String),
    Ext(Vec<String>),
    Type(String),
    Size(Cmp, u64),
    /// Modified within [from, to).
    Date(SystemTime, SystemTime),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    terms: Vec<Term>,
}

/// A recognised token, for showing as a chip.
pub struct Chip {
    pub key: &'static str,
    pub value: String,
}

impl Filter {
    pub fn parse(text: &str) -> Self {
        let terms = text
            .split_whitespace()
            .map(|tok| parse_token(tok).unwrap_or_else(|| Term::Word(tok.to_lowercase())))
            .collect();
        Self { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// The plain words (lower case), without the `ext:`-style tokens.
    pub fn words(&self) -> Vec<String> {
        self.terms
            .iter()
            .filter_map(|t| match t {
                Term::Word(w) => Some(w.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn matches(&self, e: &Entry) -> bool {
        self.matches_name(&e.name_lower, e.is_dir)
            && self.terms.iter().all(|t| match t {
                Term::Size(cmp, n) => match cmp {
                    Cmp::Lt => e.size < *n,
                    Cmp::Le => e.size <= *n,
                    Cmp::Gt => e.size > *n,
                    Cmp::Ge => e.size >= *n,
                    Cmp::Eq => e.size == *n,
                },
                Term::Date(from, to) => e.modified.is_some_and(|m| m >= *from && m < *to),
                _ => true,
            })
    }

    /// Like `matches`, but the words may also be in the path.
    pub fn matches_path(&self, e: &Entry) -> bool {
        let path = e.path.to_string_lossy().to_lowercase();
        let (words, rest): (Vec<&Term>, Vec<&Term>) = self.terms.iter().partition(|t| matches!(t, Term::Word(_)));
        words.iter().all(|t| matches!(t, Term::Word(w) if path.contains(w.as_str()) || e.name_lower.contains(w.as_str())))
            && Filter { terms: rest.into_iter().cloned().collect() }.matches(e)
    }

    /// What can be told from the name alone; `matches` has the last word when
    /// `needs_details`.
    pub fn matches_name(&self, name_lower: &str, is_dir: bool) -> bool {
        self.terms.iter().all(|t| match t {
            Term::Word(w) => name_lower.contains(w.as_str()),
            Term::Ext(exts) => !is_dir && exts.iter().any(|x| ext_of(name_lower) == x.as_str()),
            Term::Type(k) => type_matches(k, name_lower, is_dir),
            Term::Size(..) => !is_dir,
            Term::Date(..) => true,
        })
    }

    /// Whether the size or date of an item matters.
    pub fn needs_details(&self) -> bool {
        self.terms.iter().any(|t| matches!(t, Term::Size(..) | Term::Date(..)))
    }
}

/// Tokens of `text` that are recognised filters (not plain words).
pub fn chips(text: &str) -> Vec<Chip> {
    text.split_whitespace()
        .filter_map(|tok| {
            parse_token(tok)?;
            let (k, v) = tok.split_once(':')?;
            let key = match k.to_lowercase().as_str() {
                "ext" => "ext",
                "type" | "kind" => "type",
                "size" => "size",
                "date" | "modified" => "date",
                _ => return None,
            };
            Some(Chip {
                key,
                value: v.to_owned(),
            })
        })
        .collect()
}

fn ext_of(name_lower: &str) -> &str {
    match name_lower.rfind('.') {
        Some(k) if k > 0 => &name_lower[k + 1..],
        _ => "",
    }
}

fn parse_token(tok: &str) -> Option<Term> {
    let (k, v) = tok.split_once(':')?;
    if v.is_empty() {
        return None;
    }
    match k.to_lowercase().as_str() {
        "ext" => Some(Term::Ext(
            v.split(',')
                .map(|x| x.trim_start_matches('.').to_lowercase())
                .filter(|x| !x.is_empty())
                .collect(),
        )),
        "type" | "kind" => {
            let v = v.to_lowercase();
            (matches!(v.as_str(), "folder" | "dir" | "file") || TYPES.iter().any(|(n, _)| *n == v))
                .then_some(Term::Type(v))
        }
        "size" => {
            let (cmp, rest) = if let Some(r) = v.strip_prefix(">=") {
                (Cmp::Ge, r)
            } else if let Some(r) = v.strip_prefix("<=") {
                (Cmp::Le, r)
            } else if let Some(r) = v.strip_prefix('>') {
                (Cmp::Gt, r)
            } else if let Some(r) = v.strip_prefix('<') {
                (Cmp::Lt, r)
            } else if let Some(r) = v.strip_prefix('=') {
                (Cmp::Eq, r)
            } else {
                (Cmp::Ge, v)
            };
            Some(Term::Size(cmp, parse_size(rest)?))
        }
        "date" | "modified" => {
            let (from, to) = parse_date(&v.to_lowercase())?;
            Some(Term::Date(from, to))
        }
        _ => None,
    }
}

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().to_lowercase();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mul: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" => 1024.0,
        "m" | "mb" => 1024.0 * 1024.0,
        "g" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" => 1024f64.powi(4),
        _ => return None,
    };
    Some((n * mul) as u64)
}

fn parse_date(v: &str) -> Option<(SystemTime, SystemTime)> {
    use jiff::civil::Date;
    use jiff::{ToSpan, ZonedDateTime, tz::TimeZone};
    let tz = TimeZone::system();
    let now = ZonedDateTime::now();
    let today = now.date();
    let to_sys = |d: Date| -> Option<SystemTime> {
        let z = d.to_zoned_datetime(tz.clone()).ok()?;
        SystemTime::try_from(z.timestamp()).ok()
    };
    let far = SystemTime::now() + Duration::from_secs(3600 * 24 * 365 * 100);
    let range = |a: Date, b: Date| Some((to_sys(a)?, to_sys(b)?));
    match v {
        "today" => range(today, today.checked_add(1.day()).ok()?),
        "yesterday" => range(today.checked_sub(1.day()).ok()?, today),
        "week" => Some((to_sys(today.checked_sub(7.days()).ok()?)?, far)),
        "month" => Some((to_sys(today.checked_sub(1.month()).ok()?)?, far)),
        "year" => Some((to_sys(today.checked_sub(1.year()).ok()?)?, far)),
        _ => {
            let parts: Vec<&str> = v.split('-').collect();
            let num = |s: &str| s.parse::<i16>().ok();
            match parts.as_slice() {
                [y] => {
                    let a = Date::new(num(y)?, 1, 1).ok()?;
                    range(a, a.checked_add(1.year()).ok()?)
                }
                [y, m] => {
                    let a = Date::new(num(y)?, num(m)? as i8, 1).ok()?;
                    range(a, a.checked_add(1.month()).ok()?)
                }
                [y, m, d] => {
                    let a = Date::new(num(y)?, num(m)? as i8, num(d)? as i8).ok()?;
                    range(a, a.checked_add(1.day()).ok()?)
                }
                _ => None,
            }
        }
    }
}

const TYPES: [(&str, &[&str]); 7] = [
    (
        "image",
        &["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "ico", "tif", "tiff", "heic", "raw"],
    ),
    ("video", &["mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v"]),
    ("audio", &["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma"]),
    (
        "doc",
        &[
            "pdf", "doc", "docx", "txt", "md", "rtf", "odt", "xls", "xlsx", "csv", "ppt", "pptx",
        ],
    ),
    (
        "code",
        &[
            "rs", "c", "cpp", "h", "hpp", "py", "js", "ts", "tsx", "jsx", "json", "toml", "yaml",
            "yml", "html", "css", "cs", "java", "go", "sh", "ps1", "lua",
        ],
    ),
    ("archive", &["zip", "7z", "rar", "tar", "gz", "xz", "bz2", "iso"]),
    ("program", &["exe", "msi", "bat", "cmd", "com", "lnk"]),
];

fn type_matches(k: &str, name_lower: &str, is_dir: bool) -> bool {
    match k {
        "folder" | "dir" => is_dir,
        "file" => !is_dir,
        _ => {
            !is_dir
                && TYPES
                    .iter()
                    .find(|(n, _)| *n == k)
                    .is_some_and(|(_, exts)| exts.contains(&ext_of(name_lower)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(name: &str, size: u64, dir: bool) -> Entry {
        Entry {
            name: name.to_owned(),
            name_lower: name.to_lowercase(),
            path: PathBuf::from(name),
            is_dir: dir,
            size,
            modified: Some(SystemTime::now()),
            created: None,
            hidden: false,
        }
    }

    #[test]
    fn words_can_be_in_the_path() {
        let e = Entry { name: "a.jpg".into(), name_lower: "a.jpg".into(), path: "/mnt/Trip to Rome/a.jpg".into(), size: 5 << 20, ..Entry::default() };
        for (q, ok) in [("rome trip", true), ("rome type:image", true), ("rome type:video", false), ("a.jpg size:>1MB", true), ("paris", false)] {
            assert_eq!(Filter::parse(q).matches_path(&e), ok, "{q}");
        }
    }

    #[test]
    fn folders_or_files_only() {
        let f = Filter::parse("type:folder ");
        assert!(f.matches(&entry("Projects", 0, true)));
        assert!(!f.matches(&entry("a.txt", 3, false)));
        let f = Filter::parse("type:file");
        assert!(!f.matches(&entry("Projects", 0, true)));
        assert!(f.matches(&entry("a.txt", 3, false)));
    }

    #[test]
    fn smart_tokens() {
        let f = Filter::parse("ext:rs size:>10KB");
        assert!(f.matches(&entry("app.rs", 62_000, false)));
        assert!(!f.matches(&entry("main.rs", 900, false)));
        assert!(!f.matches(&entry("notes.md", 62_000, false)));
        let f = Filter::parse("type:image date:today");
        assert!(f.matches(&entry("Photo.JPG", 5, false)));
        assert!(!f.matches(&entry("src", 0, true)));
        let f = Filter::parse("app");
        assert!(f.matches(&entry("App.rs", 1, false)));
        assert!(!f.matches(&entry("fs.rs", 1, false)));
        // Unknown keys are just words.
        let f = Filter::parse("c:");
        assert!(f.matches(&entry("abc:", 1, false)));
        assert_eq!(chips("ext:rs foo size:>1mb").len(), 2);
    }
}
