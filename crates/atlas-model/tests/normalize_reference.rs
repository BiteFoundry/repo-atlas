//! The byte-stepping `normalize` (8단계) against the character-stepping one it replaced, kept
//! here word for word as `reference`: hash cases, every function body in the fixtures, and random
//! text made of the characters the rules look at plus multi-byte ones.
mod common;

use atlas_model::hash::normalize;
use regex::Regex;
use std::sync::LazyLock;

static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_]$").expect("static pattern"));

fn is_word(c: Option<char>) -> bool {
    match c {
        None => false,
        Some(c) if c.is_ascii() => c.is_ascii_alphanumeric() || c == '_',
        Some(c) => {
            let mut buf = [0u8; 4];
            WORD.is_match(c.encode_utf8(&mut buf))
        }
    }
}

/// ECMAScript WhiteSpace and LineTerminator, the set JavaScript's `\s` matches.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

struct Out {
    text: String,
    last: Option<char>,
    gap: bool,
}

impl Out {
    fn emit(&mut self, chars: &[char]) {
        if self.gap && is_word(self.last) && is_word(chars.first().copied()) {
            self.text.push(' ');
        }
        self.gap = false;
        self.text.extend(chars);
        if let Some(&c) = chars.last() {
            self.last = Some(c);
        }
    }
}

/// Drops comments and the whitespace between tokens, keeping one space between two word characters
/// and every literal exactly as written.
fn reference(code: &str) -> String {
    let s: Vec<char> = code.chars().collect();
    let n = s.len();
    let at = |i: usize| s.get(i).copied();
    let mut out = Out {
        text: String::with_capacity(code.len()),
        last: None,
        gap: false,
    };
    let mut i = 0;
    while i < n {
        let c = s[i];
        let d = at(i + 1);
        if is_js_space(c) {
            out.gap = true;
            i += 1;
            continue;
        }
        if c == '/' && d == Some('/') {
            while i < n && s[i] != '\n' {
                i += 1;
            }
            out.gap = true;
            continue;
        }
        if c == '/' && d == Some('*') {
            let mut depth = 1;
            i += 2;
            while i < n && depth > 0 {
                if s[i] == '/' && at(i + 1) == Some('*') {
                    depth += 1;
                    i += 2;
                } else if s[i] == '*' && at(i + 1) == Some('/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.gap = true;
            continue;
        }
        let prev = if i > 0 { Some(s[i - 1]) } else { None };
        if (c == 'r' || ((c == 'b' || c == 'c') && d == Some('r'))) && !is_word(prev) {
            let mut j = i + if c == 'r' { 1 } else { 2 };
            let mut hashes = 0;
            while at(j) == Some('#') {
                hashes += 1;
                j += 1;
            }
            if at(j) == Some('"') {
                let mut k = j + 1;
                while k < n {
                    if s[k] != '"' {
                        k += 1;
                        continue;
                    }
                    let mut h = 0;
                    while h < hashes && at(k + 1 + h) == Some('#') {
                        h += 1;
                    }
                    if h == hashes {
                        k += 1 + hashes;
                        break;
                    }
                    k += 1;
                }
                let end = k.min(n);
                out.emit(&s[i..end]);
                i = end;
                continue;
            }
        }
        if c == '"' {
            let mut k = i + 1;
            while k < n && s[k] != '"' {
                if s[k] == '\\' {
                    k += 1;
                }
                k += 1;
            }
            let end = (k + 1).min(n);
            out.emit(&s[i..end]);
            i = end;
            continue;
        }
        if c == '\'' {
            if d == Some('\\') {
                let mut k = i + 3;
                while k < n && s[k] != '\'' {
                    k += 1;
                }
                let end = (k + 1).min(n);
                out.emit(&s[i..end]);
                i = end;
                continue;
            }
            if d.is_some() && at(i + 2) == Some('\'') {
                out.emit(&s[i..i + 3]);
                i += 3;
                continue;
            }
        }
        out.emit(&s[i..i + 1]);
        i += 1;
    }
    out.text
}

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[test]
fn hash_cases_and_fixture_bodies() {
    let mut codes: Vec<String> = Vec::new();
    for c in common::read_json("hash/cases.json")["cases"]
        .as_array()
        .unwrap()
    {
        codes.push(c["code"].as_str().unwrap().into());
    }
    for name in ["strata", "synth-small", "extract-mini", "extract-svc"] {
        let d = common::read_json(&format!("{name}/atlas-data.json"));
        let mut lists = vec![&d["base"]["functions"]];
        for c in d["commits"].as_array().into_iter().flatten() {
            lists.push(&c["delta"]["functions"]["added"]);
            lists.push(&c["delta"]["functions"]["modified"]);
        }
        for f in lists.into_iter().filter_map(|l| l.as_array()).flatten() {
            codes.push(f["code"].as_str().unwrap().into());
        }
    }
    assert!(codes.len() > 100);
    for code in &codes {
        assert_eq!(normalize(code), reference(code), "{code:?}");
    }
}

#[test]
fn random_text() {
    const PIECES: &[&str] = &[
        "/",
        "*",
        "\"",
        "'",
        "\\",
        "r",
        "b",
        "c",
        "#",
        "\n",
        " ",
        "\t",
        "\r",
        "x",
        "_",
        "9",
        "a",
        "fn",
        "r#\"",
        "\"#",
        "br\"",
        "cr#",
        "'\\",
        "/*",
        "*/",
        "//",
        "é",
        "값",
        "٣",
        "😀",
        "\u{a0}",
        "\u{feff}",
        "\u{3000}",
        "\u{2028}",
        "\u{85}",
        "\u{200b}",
        "\u{1680}",
        "ǅ",
        "Ⅻ",
        "'값'",
        "'😀'",
        "\\값",
        "\"값\\😀\"",
        "r값",
        "값r\"",
    ];
    let mut rng = XorShift(0x2545_f491_4f6c_dd1d);
    for _ in 0..20_000 {
        let len = (rng.next() % 40) as usize;
        let code: String = (0..len)
            .map(|_| PIECES[(rng.next() % PIECES.len() as u64) as usize])
            .collect();
        assert_eq!(normalize(&code), reference(&code), "{code:?}");
    }
}
