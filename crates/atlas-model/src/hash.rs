//! Body hash v1 (docs/DATA-SCHEMA.md 5장). Must match scripts/lib/hash.mjs on every case in
//! fixtures/hash/cases.json.
//!
//! Character classes follow JavaScript, not Rust's own definitions:
//! whitespace is ECMAScript `\s` (includes U+FEFF, excludes U+0085), and a word character is
//! `[\p{L}\p{N}_]` (Rust's `char::is_alphabetic` is a different set).

use regex::Regex;
use sha2::{Digest, Sha256};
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
    fn emit(&mut self, piece: &str) {
        if self.gap && is_word(self.last) && is_word(piece.chars().next()) {
            self.text.push(' ');
        }
        self.gap = false;
        self.text.push_str(piece);
        if let Some(c) = piece.chars().next_back() {
            self.last = Some(c);
        }
    }
}

/// The ASCII bytes that are emitted as they are wherever they stand: not whitespace, and not the
/// start of a comment, a literal or a raw string prefix.
static PLAIN: [bool; 256] = {
    let mut t = [false; 256];
    let mut b = 0;
    while b < 128 {
        t[b] = !matches!(
            b as u8,
            b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ' | b'/' | b'"' | b'\'' | b'r' | b'b' | b'c'
        );
        b += 1;
    }
    t
};

/// Whether the ASCII byte at `i` (after at least one byte) takes the last branch of
/// [`normalize`], so it can join the piece before it: `/` that starts no comment, and `r`, `b` or
/// `c` that cannot start a raw string (after a word character, or not followed by one).
fn plain_after(s: &[u8], i: usize) -> bool {
    let next = s.get(i + 1).copied();
    match s[i] {
        b'/' => !matches!(next, Some(b'/' | b'*')),
        b'r' | b'b' | b'c' if s[i - 1].is_ascii_alphanumeric() || s[i - 1] == b'_' => true,
        b'r' => !matches!(next, Some(b'#' | b'"')),
        b'b' | b'c' => next != Some(b'r'),
        b => PLAIN[usize::from(b)],
    }
}

/// Drops comments and the whitespace between tokens, keeping one space between two word characters
/// and every literal exactly as written.
///
/// Works on UTF-8 bytes. Everything it looks for (quotes, slashes, `#`, a backslash, a newline) is
/// ASCII, and no byte of a multi-byte character is ASCII, so stepping over bytes finds the same
/// places as stepping over characters would. Characters are read whole only where the rules care
/// about one: whitespace, the character before a raw string, and the one inside `'x'`.
pub fn normalize(code: &str) -> String {
    let s = code.as_bytes();
    let n = s.len();
    let at = |i: usize| s.get(i).copied();
    let mut out = Out {
        text: String::with_capacity(code.len()),
        last: None,
        gap: false,
    };
    // `i` is always at a character boundary
    let mut i = 0;
    while i < n {
        let c = if s[i].is_ascii() {
            char::from(s[i])
        } else {
            code[i..].chars().next().expect("i < n")
        };
        let len = c.len_utf8();
        let d = at(i + len);
        if is_js_space(c) {
            out.gap = true;
            i += len;
            while i < n && matches!(s[i], b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ') {
                i += 1;
            }
            continue;
        }
        if c == '/' && d == Some(b'/') {
            while i < n && s[i] != b'\n' {
                i += 1;
            }
            out.gap = true;
            continue;
        }
        if c == '/' && d == Some(b'*') {
            let mut depth = 1;
            i += 2;
            while i < n && depth > 0 {
                if s[i] == b'/' && at(i + 1) == Some(b'*') {
                    depth += 1;
                    i += 2;
                } else if s[i] == b'*' && at(i + 1) == Some(b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            out.gap = true;
            continue;
        }
        if (c == 'r' || ((c == 'b' || c == 'c') && d == Some(b'r')))
            && !is_word(code[..i].chars().next_back())
        {
            let mut j = i + if c == 'r' { 1 } else { 2 };
            let mut hashes = 0;
            while at(j) == Some(b'#') {
                hashes += 1;
                j += 1;
            }
            if at(j) == Some(b'"') {
                let mut k = j + 1;
                while k < n {
                    if s[k] != b'"' {
                        k += 1;
                        continue;
                    }
                    let mut h = 0;
                    while h < hashes && at(k + 1 + h) == Some(b'#') {
                        h += 1;
                    }
                    if h == hashes {
                        k += 1 + hashes;
                        break;
                    }
                    k += 1;
                }
                let end = k.min(n);
                out.emit(&code[i..end]);
                i = end;
                continue;
            }
        }
        if c == '"' {
            let mut k = i + 1;
            while k < n && s[k] != b'"' {
                if s[k] == b'\\' {
                    k += 1;
                }
                k += 1;
            }
            let end = (k + 1).min(n);
            out.emit(&code[i..end]);
            i = end;
            continue;
        }
        if c == '\'' {
            if d == Some(b'\\') {
                let mut k = i + 3;
                while k < n && s[k] != b'\'' {
                    k += 1;
                }
                let end = (k + 1).min(n);
                out.emit(&code[i..end]);
                i = end;
                continue;
            }
            if let Some(x) = code[i + 1..].chars().next() {
                let close = i + 1 + x.len_utf8();
                if at(close) == Some(b'\'') {
                    out.emit(&code[i..close + 1]);
                    i = close + 1;
                    continue;
                }
            }
        }
        // this character and the plain ones after it, in one piece
        let mut end = i + len;
        while end < n && (PLAIN[usize::from(s[end])] || plain_after(s, end)) {
            end += 1;
        }
        out.emit(&code[i..end]);
        i = end;
    }
    out.text
}

/// First 16 lowercase hex digits of SHA-256 over the UTF-8 bytes of [`normalize`]`(code)`.
pub fn body_hash(code: &str) -> String {
    let digest = Sha256::digest(normalize(code).as_bytes());
    let mut hex = String::with_capacity(16);
    for b in digest.iter().take(8) {
        hex.push(char::from_digit(u32::from(b >> 4), 16).expect("nibble"));
        hex.push(char::from_digit(u32::from(b & 15), 16).expect("nibble"));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hash() {
        assert_eq!(normalize("fn a() {}"), "fn a(){}");
        assert_eq!(body_hash("fn a() {}"), body_hash("fn   a ( ) { }"));
        assert_eq!(body_hash("").len(), 16);
    }

    #[test]
    fn unterminated_literals_do_not_panic() {
        for code in [
            "\"abc",
            "r#\"abc",
            "'\\",
            "'",
            "/* open",
            "br##\"x\"#",
            "\"\\",
        ] {
            let _ = normalize(code);
        }
    }
}
