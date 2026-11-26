//! Widths and wrapping for text that mixes Hangul (two columns) and ASCII.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn width(s: &str) -> usize {
    s.width()
}

/// `s` broken into lines of at most `w` columns, at spaces where a word fits, else anywhere.
pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(4);
    let mut out = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let (lw, ww) = (line.width(), word.width());
            if !line.is_empty() && lw + 1 + ww <= w {
                line.push(' ');
                line.push_str(word);
                continue;
            }
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            for ch in word.chars() {
                if line.width() + ch.width().unwrap_or(0) > w {
                    out.push(std::mem::take(&mut line));
                }
                line.push(ch);
            }
        }
        out.push(line);
    }
    out
}

/// `s` cut to `w` columns, with … when cut.
pub fn fit(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let mut out = String::new();
    for ch in s.chars() {
        if out.width() + ch.width().unwrap_or(0) + 1 > w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// Where a C or C++ name has its top-level brackets: `(` and `<` outside any other bracket.
fn top_level(s: &str) -> Vec<(usize, char)> {
    let (mut angle, mut paren, mut out) = (0usize, 0usize, Vec::new());
    for (i, c) in s.char_indices() {
        match c {
            '<' | '(' if angle == 0 && paren == 0 => out.push((i, c)),
            _ => {}
        }
        match c {
            '<' => angle += 1,
            '>' => angle = angle.saturating_sub(1),
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            _ => {}
        }
    }
    out
}

/// The byte index just past the bracket that closes the one opening at `at`.
fn closing(s: &str, at: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    for (i, c) in s[at..].char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return at + i + c.len_utf8();
            }
        }
    }
    s.len()
}

/// `s` with the insides of its top-level brackets of kind `open` replaced by …: only the first
/// such bracket (the parameter list) when `first` is set.
fn collapse(s: &str, open: char, close: char, first: bool) -> String {
    let mut out = String::new();
    let mut last = 0;
    for (at, c) in top_level(s) {
        if c != open || at < last {
            continue;
        }
        let end = closing(s, at, open, close);
        out.push_str(&s[last..=at]);
        if end > at + 2 {
            out.push('…');
        }
        out.push_str(&s[end - close.len_utf8()..end]);
        last = end;
        if first {
            break;
        }
    }
    out.push_str(&s[last..]);
    out
}

/// A C or C++ function name cut to `w` columns where the cut is least missed: the parameter list
/// first (`Server::handle(…)`), then template arguments (`LruCache<…>::get(…)`), then leading
/// qualifiers (`…::get(…)`), and only then anywhere, with … (`fit`).
pub fn short_name(s: &str, w: usize) -> String {
    if s.width() <= w {
        return s.to_string();
    }
    let s = collapse(s, '(', ')', true);
    if s.width() <= w {
        return s;
    }
    let s = collapse(&s, '<', '>', false);
    if s.width() <= w {
        return s;
    }
    // the qualifiers: `::` outside brackets (none are left inside after the collapses)
    let mut rest = s.as_str();
    while let Some(i) = rest.find("::") {
        let next = &rest[i + 2..];
        if next.is_empty() {
            break;
        }
        rest = next;
        let cut = format!("…::{rest}");
        if cut.width() <= w {
            return cut;
        }
    }
    fit(&s, w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_at_spaces_and_inside_long_words() {
        assert_eq!(
            wrap("주문 목록을 돌려준다", 8),
            ["주문", "목록을", "돌려준다"]
        );
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(fit("주문 목록", 6), "주문 …");
    }

    #[test]
    fn cpp_names_lose_parameters_then_templates_then_qualifiers() {
        let n = "LruCache<std::string, std::shared_ptr<Entry>>::get(const std::string &)";
        assert_eq!(short_name(n, 80), n);
        assert_eq!(
            short_name(n, 60),
            "LruCache<std::string, std::shared_ptr<Entry>>::get(…)"
        );
        assert_eq!(short_name(n, 30), "LruCache<…>::get(…)");
        assert_eq!(short_name(n, 10), "…::get(…)");
        assert_eq!(short_name(n, 6), "LruCa…");
        assert_eq!(short_name("Server::run()", 8), "…::run()");
        assert_eq!(
            short_name("run_workload<kv::store::MemStorage>(const Workload &)", 30),
            "run_workload<…>(…)"
        );
        assert_eq!(
            short_name("Stopwatch::elapsed_ms() const", 21),
            "…::elapsed_ms() const"
        );
    }
}
