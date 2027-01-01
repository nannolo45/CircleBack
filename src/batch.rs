//! Batch rename (find and replace, or a template) for one name, and glob
//! patterns for "select by pattern". Pure functions, so they are easy to test.
//! `renames` works out the names of a whole selection.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Replace,
    Template,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub mode: Mode,
    pub find: String,
    pub replace: String,
    pub case_sensitive: bool,
    /// For example "Holiday ###" or "{date} {name}". `#` runs become the
    /// number, zero-padded to the run's length.
    pub template: String,
    pub start: u32,
    /// Leave the extension alone (Template mode).
    pub keep_ext: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Self {
            mode: Mode::Replace,
            find: String::new(),
            replace: String::new(),
            case_sensitive: false,
            template: "{name} ###".to_owned(),
            start: 1,
            keep_ext: true,
        }
    }
}

pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

fn replace_all(s: &str, find: &str, with: &str, case_sensitive: bool) -> String {
    if find.is_empty() {
        return s.to_owned();
    }
    if case_sensitive {
        return s.replace(find, with);
    }
    let lower = s.to_lowercase();
    let f = find.to_lowercase();
    // Only safe when lowercasing keeps byte offsets (true for nearly all names).
    if lower.len() != s.len() {
        return s.replace(find, with);
    }
    let mut out = String::new();
    let mut i = 0;
    while let Some(k) = lower[i..].find(&f) {
        out.push_str(&s[i..i + k]);
        out.push_str(with);
        i += k + f.len();
    }
    out.push_str(&s[i..]);
    out
}

fn date(t: Option<SystemTime>) -> String {
    t.and_then(|t| jiff::Timestamp::try_from(t).ok())
        .map(|ts| {
            ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d")
                .to_string()
        })
        .unwrap_or_default()
}

/// What a camera noted about a photo, as it is written in names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Photo {
    /// "2026-08-26"
    pub day: String,
    /// "10-00-00"
    pub time: String,
    pub camera: String,
}

/// Words in a template that stand for something, with an example.
pub const TAKEN: &str = "{taken}";
pub const TIME: &str = "{time}";
pub const CAMERA: &str = "{camera}";

impl Spec {
    /// The name for `name`, which is the `n`th. Err: what the photo doesn't say.
    pub fn name(&self, name: &str, modified: Option<SystemTime>, n: u64, photo: &Photo) -> Result<String, &'static str> {
        if self.mode == Mode::Replace {
            return Ok(replace_all(name, &self.find, &self.replace, self.case_sensitive));
        }
        let (stem, ext) = split_ext(name);
        let mut out = String::new();
        let mut rest = self.template.as_str();
        while let Some(c) = rest.chars().next() {
            let width = rest.len() - rest.trim_start_matches('#').len();
            if width > 0 {
                out.push_str(&format!("{n:0width$}"));
                rest = &rest[width..];
                continue;
            }
            let word = rest.find('}').map_or("", |k| &rest[..=k]);
            let noted = |s: &str, missing| if s.is_empty() { Err(missing) } else { Ok(s.to_owned()) };
            let text = match word {
                "{name}" => stem.to_owned(),
                "{ext}" => ext.trim_start_matches('.').to_owned(),
                "{date}" => date(modified),
                TAKEN => noted(&photo.day, tr!("no date taken"))?,
                TIME => noted(&photo.time, tr!("no date taken"))?,
                CAMERA => noted(&photo.camera, tr!("no camera noted"))?,
                _ => {
                    out.push(c);
                    rest = &rest[c.len_utf8()..];
                    continue;
                }
            };
            out.push_str(&text);
            rest = &rest[word.len()..];
        }
        if self.keep_ext {
            out.push_str(ext);
        }
        Ok(out)
    }

    /// The names depend on what is in the photos.
    pub fn needs_photos(&self) -> bool {
        self.mode == Mode::Template && [TAKEN, TIME, CAMERA].iter().any(|w| self.template.contains(w))
    }

    pub fn has_number(&self) -> bool {
        self.mode == Mode::Template && self.template.contains('#')
    }

    /// Files that differ in their extension only still do afterwards.
    pub fn tells_ext(&self) -> bool {
        self.mode == Mode::Template && (self.keep_ext || self.template.contains("{ext}"))
    }
}

/// How often each new name comes up in its folder (`folders`: where each item is).
pub fn count_names(names: &[String], folders: &[PathBuf]) -> HashMap<(PathBuf, String), usize> {
    let mut n = HashMap::new();
    for (name, folder) in names.iter().zip(folders) {
        *n.entry((folder.clone(), name.trim().to_lowercase())).or_default() += 1;
    }
    n
}

/// Why a new name can't be used in `folder`, if it can't.
pub fn problem(new: &str, folder: &Path, counts: &HashMap<(PathBuf, String), usize>) -> Option<&'static str> {
    let t = new.trim();
    if t.is_empty() {
        return Some(tr!("empty name"));
    }
    if t.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Some(tr!("not allowed: / \\ : * ? \" < > |"));
    }
    if counts.get(&(folder.to_path_buf(), t.to_lowercase())).is_some_and(|n| *n > 1) {
        return Some(tr!("same name twice"));
    }
    None
}

/// Case-insensitive glob with `*` and `?`. Several patterns can be given,
/// separated by `;`, `,` or spaces: `*.jpg *.png`.
pub fn glob_match(patterns: &str, name: &str) -> bool {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    patterns
        .split([';', ',', ' '])
        .filter(|p| !p.is_empty())
        .any(|p| {
            let p: Vec<char> = p.to_lowercase().chars().collect();
            // A pattern without wildcards matches names containing it.
            if !p.contains(&'*') && !p.contains(&'?') {
                let s: String = p.iter().collect();
                let n: String = name.iter().collect();
                return n.contains(&s);
            }
            wild(&p, &name)
        })
}

/// The whole name against one pattern, which may contain spaces.
pub fn glob_whole(pattern: &str, name: &str) -> bool {
    let low = |s: &str| s.to_lowercase().chars().collect::<Vec<char>>();
    wild(&low(pattern), &low(name))
}

fn wild(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_template() {
        let p = Photo { day: "2026-08-26".into(), time: "10-00-00".into(), camera: "X-T5".into() };
        let names = |spec: &Spec, names: &[&str]| -> Vec<String> {
            names.iter().enumerate().map(|(k, n)| spec.name(n, None, u64::from(spec.start) + k as u64, &p).unwrap()).collect()
        };
        let spec = Spec { find: "IMG".into(), replace: "Photo".into(), ..Default::default() };
        assert_eq!(names(&spec, &["img_1.jpg", "x.png"]), ["Photo_1.jpg", "x.png"]);
        let of = |t: &str| Spec { mode: Mode::Template, template: t.into(), start: 9, ..Default::default() };
        assert_eq!(names(&of("Rome ###"), &["a.jpg", "b.JPG", "notes"]), ["Rome 009.jpg", "Rome 010.JPG", "Rome 011"]);
        assert_eq!(names(&of("{taken} {time} {camera} {x} é{name}"), &["a#{ext}.raf"]), ["2026-08-26 10-00-00 X-T5 {x} éa#{ext}.raf"]);
        assert_eq!(of("{camera}").name("a.raf", None, 1, &Photo::default()), Err("no camera noted"));
        let names = vec!["a".to_string(), "A".to_string()];
        let (x, y) = (PathBuf::from("/x"), PathBuf::from("/y"));
        let same = count_names(&names, &[x.clone(), x.clone()]);
        assert_eq!(problem("a", &x, &same), Some("same name twice"));
        assert_eq!(problem("b", &x, &same), None);
        // Search results from different folders can get the same name.
        assert_eq!(problem("a", &x, &count_names(&names, &[x.clone(), y])), None);
    }

    #[test]
    fn globs() {
        assert!(glob_match("*.jpg", "Holiday.JPG"));
        assert!(glob_match("*.png; *.jpg", "a.jpg"));
        assert!(!glob_match("*.jpg", "a.jpeg"));
        assert!(glob_match("ima?e*", "image01.png"));
        assert!(glob_match("report", "Q3 report.pdf"));
    }
}
