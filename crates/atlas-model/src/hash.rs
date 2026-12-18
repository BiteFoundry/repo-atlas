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

/// Where normalized text goes: a `String` for [`normalize`], straight into SHA-256 for
/// [`body_hash`].
trait Sink {
    fn put(&mut self, s: &str);
}

impl Sink for String {
    fn put(&mut self, s: &str) {
        self.push_str(s);
    }
}

impl Sink for Sha256 {
    fn put(&mut self, s: &str) {
        self.update(s.as_bytes());
    }
}

struct Out<S> {
    sink: S,
    last: Option<char>,
    gap: bool,
}

impl<S: Sink> Out<S> {
    fn emit(&mut self, piece: &str) {
        if self.gap && is_word(self.last) && is_word(piece.chars().next()) {
            self.sink.put(" ");
        }
        self.gap = false;
        self.sink.put(piece);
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

fn block_comment_end(s: &[u8], mut i: usize) -> usize {
    let n = s.len();
    let at = |i: usize| s.get(i).copied();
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
    i
}

fn gap_end(s: &[u8], mut i: usize, c: char) -> Option<usize> {
    let n = s.len();
    if is_js_space(c) {
        i += c.len_utf8();
        while i < n && matches!(s[i], b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ') {
            i += 1;
        }
        return Some(i);
    }
    if c != '/' {
        return None;
    }
    match s.get(i + 1) {
        Some(b'/') => {
            while i < n && s[i] != b'\n' {
                i += 1;
            }
            Some(i)
        }
        Some(b'*') => Some(block_comment_end(s, i)),
        _ => None,
    }
}

fn raw_string_end(code: &str, i: usize, prefix_len: usize) -> Option<usize> {
    if is_word(code[..i].chars().next_back()) {
        return None;
    }
    let s = code.as_bytes();
    let n = s.len();
    let at = |i: usize| s.get(i).copied();
    let mut j = i + prefix_len;
    let mut hashes = 0;
    while at(j) == Some(b'#') {
        hashes += 1;
        j += 1;
    }
    if at(j) != Some(b'"') {
        return None;
    }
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
    Some(k.min(n))
}

fn string_end(s: &[u8], i: usize) -> usize {
    let n = s.len();
    let mut k = i + 1;
    while k < n && s[k] != b'"' {
        if s[k] == b'\\' {
            k += 1;
        }
        k += 1;
    }
    (k + 1).min(n)
}

fn char_end(code: &str, i: usize) -> Option<usize> {
    let s = code.as_bytes();
    let n = s.len();
    if s.get(i + 1) == Some(&b'\\') {
        let mut k = i + 3;
        while k < n && s[k] != b'\'' {
            k += 1;
        }
        return Some((k + 1).min(n));
    }
    let x = code[i + 1..].chars().next()?;
    let close = i + 1 + x.len_utf8();
    (s.get(close) == Some(&b'\'')).then_some(close + 1)
}

fn piece_end(code: &str, i: usize, c: char) -> usize {
    let s = code.as_bytes();
    let literal = match c {
        'r' => raw_string_end(code, i, 1),
        'b' | 'c' if s.get(i + 1) == Some(&b'r') => raw_string_end(code, i, 2),
        '"' => Some(string_end(s, i)),
        '\'' => char_end(code, i),
        _ => None,
    };
    if let Some(end) = literal {
        return end;
    }
    // this character and the plain ones after it, in one piece
    let mut end = i + c.len_utf8();
    while end < s.len() && (PLAIN[usize::from(s[end])] || plain_after(s, end)) {
        end += 1;
    }
    end
}

/// Drops comments and the whitespace between tokens, keeping one space between two word characters
/// and every literal exactly as written.
///
/// Works on UTF-8 bytes. Everything it looks for (quotes, slashes, `#`, a backslash, a newline) is
/// ASCII, and no byte of a multi-byte character is ASCII, so stepping over bytes finds the same
/// places as stepping over characters would. Characters are read whole only where the rules care
/// about one: whitespace, the character before a raw string, and the one inside `'x'`.
pub fn normalize(code: &str) -> String {
    normalize_into(code, String::with_capacity(code.len()))
}

/// [`normalize`], each piece given to `sink` as it is found.
fn normalize_into<S: Sink>(code: &str, sink: S) -> S {
    let s = code.as_bytes();
    let n = s.len();
    let mut out = Out {
        sink,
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
        if let Some(end) = gap_end(s, i, c) {
            out.gap = true;
            i = end;
            continue;
        }
        let end = piece_end(code, i, c);
        out.emit(&code[i..end]);
        i = end;
    }
    out.sink
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex_prefix(bytes: &[u8], count: usize) -> String {
    let mut hex = String::with_capacity(count * 2);
    for &b in bytes.iter().take(count) {
        hex.push(char::from(HEX[usize::from(b >> 4)]));
        hex.push(char::from(HEX[usize::from(b & 15)]));
    }
    hex
}

/// First 16 lowercase hex digits of SHA-256 over the UTF-8 bytes of [`normalize`]`(code)`. The
/// normalized text goes into the hash as it is made, never held whole.
pub fn body_hash(code: &str) -> String {
    let digest = normalize_into(code, Sha256::new()).finalize();
    hex_prefix(&digest, 8)
}

/// First 32 lowercase hex digits (128 bits) of a SHA-256 digest, matching the C++ parse cache.
pub fn file_hash_digest(digest: &[u8; 32]) -> String {
    hex_prefix(digest, 16)
}

/// First 32 lowercase hex digits (128 bits) of the SHA-256 of raw file bytes.
pub fn file_hash(bytes: &[u8]) -> String {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    file_hash_digest(&digest)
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
