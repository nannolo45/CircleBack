//! `tr!("Text")` and `trf!("Text {n}", ...)`: the text in the language the
//! app runs in. Every translation is compiled in from `lang/strings.txt`, so
//! a text without one, or with a placeholder that doesn't exist, doesn't
//! build.
//!
//! `tr!` gives a `&'static str`. `trf!` takes what `format!` takes and gives
//! a `String`. In a translation of `trf!`, `{n|Datei|Dateien}` picks the form
//! that goes with the number `n` (three forms for Russian); it works with
//! `{n}`, `{0}` and `{}` alike.
//!
//! Where one English text needs different translations, a note after `##`
//! tells them apart: `tr!("Up##key")`. The note is never shown.

use proc_macro::{Delimiter, Group, Ident, Literal, Punct, Spacing, Span, TokenStream, TokenTree};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The languages in `strings.txt`, with their `Lang` variants.
const LANGS: [(&str, &str); 3] = [("de", "De"), ("ru", "Ru"), ("it", "It")];

type Catalog = HashMap<String, [Option<String>; 3]>;

fn catalog() -> &'static Result<Catalog, String> {
    static C: OnceLock<Result<Catalog, String>> = OnceLock::new();
    C.get_or_init(|| {
        let dir = std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?;
        let file = std::path::Path::new(&dir).join("lang/strings.txt");
        let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        parse(&text)
    })
}

/// An English text on a line of its own, then an indented line per language.
fn parse(text: &str) -> Result<Catalog, String> {
    let mut out = Catalog::new();
    let mut key: Option<String> = None;
    for (n, line) in text.lines().enumerate() {
        let at = |what: &str| format!("lang/strings.txt line {}: {what}", n + 1);
        if line.is_empty() || line.starts_with("# ") || line == "#" {
            continue;
        }
        if let Some(rest) = line.strip_prefix('\t') {
            let (lang, t) = rest.split_once('=').ok_or_else(|| at("expected language=text"))?;
            let k = LANGS.iter().position(|l| l.0 == lang).ok_or_else(|| at("unknown language"))?;
            let key = key.as_ref().ok_or_else(|| at("a translation before any text"))?;
            let e = out.get_mut(key).ok_or_else(|| at("no text"))?;
            if e[k].replace(unescape(t)).is_some() {
                return Err(at("this language twice"));
            }
        } else {
            let k = unescape(line);
            if out.insert(k.clone(), [None, None, None]).is_some() {
                return Err(at("this text is already in the list"));
            }
            key = Some(k);
        }
    }
    Ok(out)
}

/// `\n`, `\\`, and `\s` for a space at either end of a line.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some('n') => out.push('\n'),
                Some('s') => out.push(' '),
                Some(c) => out.push(c),
                None => {}
            },
            c => out.push(c),
        }
    }
    out
}

/// The value of an ordinary string literal, as written in the source.
fn literal(src: &str) -> Option<String> {
    let s = src.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                let hex: String = it.by_ref().skip(1).take_while(|c| *c != '}').collect();
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            '\n' => {
                while it.peek().is_some_and(|c| c.is_whitespace()) {
                    it.next();
                }
            }
            c => out.push(c),
        }
    }
    Some(out)
}

#[proc_macro]
pub fn tr(input: TokenStream) -> TokenStream {
    expand(input, false)
}

#[proc_macro]
pub fn trf(input: TokenStream) -> TokenStream {
    expand(input, true)
}

fn expand(input: TokenStream, format: bool) -> TokenStream {
    let toks: Vec<TokenTree> = input.into_iter().collect();
    let Some(TokenTree::Literal(lit)) = toks.first() else {
        return error("expected a string literal", Span::call_site());
    };
    let span = lit.span();
    let Some(key) = literal(&lit.to_string()) else {
        return error("expected an ordinary string literal", span);
    };
    let cat = match catalog() {
        Ok(c) => c,
        Err(e) => return error(e, span),
    };
    let args = split_args(&toks[1..]);
    if !format && !args.is_empty() {
        return error("tr! takes only a text; use trf!", span);
    }
    let Some(entry) = cat.get(&key) else {
        return error(&format!("lang/strings.txt has no \"{key}\""), span);
    };
    let mut arms = TokenStream::new();
    for (k, (code, variant)) in LANGS.iter().enumerate() {
        let Some(t) = &entry[k] else {
            return error(&format!("lang/strings.txt has no {code} text for \"{key}\""), span);
        };
        arms.extend(path(&["i18n", "Lang", variant]));
        arms.extend(arrow());
        match value(t, &args, format, span) {
            Ok(v) => arms.extend(v),
            Err(e) => return error(&format!("{code} text for \"{key}\": {e}"), span),
        }
        arms.extend([comma()]);
    }
    let english = key.split_once("##").map_or(key.as_str(), |k| k.0);
    arms.extend(path(&["i18n", "Lang", "En"]));
    arms.extend(arrow());
    match value(english, &args, format, span) {
        Ok(v) => arms.extend(v),
        Err(e) => return error(&e, span),
    }

    // match crate::i18n::lang() { ... }, as one expression.
    let mut m = TokenStream::from_iter([TokenTree::Ident(Ident::new("match", Span::call_site()))]);
    m.extend(path(&["i18n", "lang"]));
    m.extend([group(Delimiter::Parenthesis, TokenStream::new()), group(Delimiter::Brace, arms)]);
    TokenStream::from_iter([group(Delimiter::None, m)])
}

/// The text itself, or the `format!` that fills it in.
fn value(text: &str, args: &[Vec<TokenTree>], format: bool, span: Span) -> Result<TokenStream, String> {
    let string = |s: &str| {
        let mut l = Literal::string(s);
        // Names inside the text (`{e}`) are looked up where the text stands.
        l.set_span(span);
        TokenTree::Literal(l)
    };
    if !format {
        return Ok(TokenStream::from_iter([string(text)]));
    }
    let (text, plurals) = plurals(text)?;
    let mut inner = TokenStream::from_iter([string(&text)]);
    for a in args {
        inner.extend([comma()]);
        inner.extend(a.iter().cloned());
    }
    for (k, (number, forms)) in plurals.iter().enumerate() {
        inner.extend([
            comma(),
            TokenTree::Ident(Ident::new(&format!("plural_{k}"), span)),
            TokenTree::Punct(Punct::new('=', Spacing::Alone)),
        ]);
        let mut call = TokenStream::from_iter([TokenTree::Punct(Punct::new('&', Spacing::Alone))]);
        match number.parse::<usize>() {
            Ok(i) => call.extend([group(
                Delimiter::Parenthesis,
                args.get(i).ok_or_else(|| format!("there is no {{{i}}}"))?.iter().cloned().collect(),
            )]),
            Err(_) => call.extend([TokenTree::Ident(Ident::new(number, span))]),
        }
        call.extend([comma(), TokenTree::Punct(Punct::new('&', Spacing::Alone))]);
        let list = forms.iter().flat_map(|f| [TokenTree::Literal(Literal::string(f)), comma()]).collect();
        call.extend([group(Delimiter::Bracket, list)]);
        inner.extend(path(&["i18n", "plural"]));
        inner.extend([group(Delimiter::Parenthesis, call)]);
    }
    Ok(TokenStream::from_iter([
        TokenTree::Ident(Ident::new("format", Span::call_site())),
        TokenTree::Punct(Punct::new('!', Spacing::Alone)),
        group(Delimiter::Parenthesis, inner),
    ]))
}

type Plurals = Vec<(String, Vec<String>)>;

/// Takes the `{n|one|many}` out of a text: each becomes `{plural_0}`...
/// `{|one|many}` goes with the `{}` before it.
fn plurals(text: &str) -> Result<(String, Plurals), String> {
    let (mut out, mut found) = (String::new(), Plurals::new());
    let mut rest = text;
    let mut seen = 0usize;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            out.push_str(&rest[..2]);
            rest = &rest[2..];
            continue;
        }
        let j = rest.find('}').ok_or("a { without its }")?;
        let body = &rest[1..j];
        if let Some((number, forms)) = body.split_once('|') {
            let forms: Vec<String> = forms.split('|').map(str::to_owned).collect();
            if !(2..=3).contains(&forms.len()) {
                return Err("a plural needs two or three forms".into());
            }
            let number = match number {
                "" => seen.checked_sub(1).ok_or("a plural without a number before it")?.to_string(),
                n => n.to_owned(),
            };
            out.push_str(&format!("{{plural_{}}}", found.len()));
            found.push((number, forms));
        } else {
            if body.is_empty() || body.starts_with(':') {
                seen += 1;
            }
            out.push_str(&rest[..=j]);
        }
        rest = &rest[j + 1..];
    }
    out.push_str(rest);
    Ok((out, found))
}

/// The arguments after the text, split at the commas between them.
fn split_args(toks: &[TokenTree]) -> Vec<Vec<TokenTree>> {
    let mut out: Vec<Vec<TokenTree>> = Vec::new();
    for t in toks {
        match t {
            TokenTree::Punct(p) if p.as_char() == ',' => out.push(Vec::new()),
            t => {
                if let Some(a) = out.last_mut() {
                    a.push(t.clone());
                }
            }
        }
    }
    out.retain(|a| !a.is_empty());
    out
}

fn path(parts: &[&str]) -> TokenStream {
    let mut out = TokenStream::from_iter([TokenTree::Ident(Ident::new("crate", Span::call_site()))]);
    for p in parts {
        out.extend([
            TokenTree::Punct(Punct::new(':', Spacing::Joint)),
            TokenTree::Punct(Punct::new(':', Spacing::Alone)),
            TokenTree::Ident(Ident::new(p, Span::call_site())),
        ]);
    }
    out
}

fn arrow() -> [TokenTree; 2] {
    [TokenTree::Punct(Punct::new('=', Spacing::Joint)), TokenTree::Punct(Punct::new('>', Spacing::Alone))]
}

fn comma() -> TokenTree {
    TokenTree::Punct(Punct::new(',', Spacing::Alone))
}

fn group(d: Delimiter, inner: TokenStream) -> TokenTree {
    TokenTree::Group(Group::new(d, inner))
}

fn error(msg: &str, span: Span) -> TokenStream {
    let mut name = Ident::new("compile_error", span);
    name.set_span(span);
    let mut l = Literal::string(msg);
    l.set_span(span);
    let mut bang = Punct::new('!', Spacing::Alone);
    bang.set_span(span);
    let mut args = Group::new(Delimiter::Parenthesis, TokenStream::from_iter([TokenTree::Literal(l)]));
    args.set_span(span);
    TokenStream::from_iter([TokenTree::Ident(name), TokenTree::Punct(bang), TokenTree::Group(args)])
}
