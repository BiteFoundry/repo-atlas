//! Code lines with the web viewer's highlighting classes (viewer/src/app/text.ts `hl`): Rust, or
//! C and C++ when the data says so (`repo.lang`).

use atlas_model::Lang;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use regex::Regex;
use std::sync::LazyLock;

static RX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(//[^\n]*)|("(?:\\.|[^"\\])*")|(b?'(?:\\.|[^'\\])')|(#\[[^\]]*\])|"#,
        r"\b(fn|pub|async|await|let|mut|if|else|match|for|while|loop|in|return|impl|trait|struct|enum|use|mod|self|Self|Some|None|Ok|Err|move|ref|where|as|const|static|crate|super|continue|break|dyn|true|false)\b|",
        r"\b([A-Z][A-Za-z0-9_]*)\b|\b([a-z_][a-z0-9_]*)!|\b(\d[\d_]*)\b|('[a-z_]+)"
    ))
    .expect("highlight pattern")
});

/// C and C++ (text.ts `RX_C`): comments (a block comment's own line, or a line inside one that
/// starts with `*`), strings and characters with their prefixes, preprocessor lines, keywords,
/// ALL_CAPS macros and constants, capitalized types, numbers with digit separators.
static RX_C: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(//.*|/\*.*?(?:\*/|$)|^\s*\*(?:[\s/].*)?$)|",
        r#"((?:u8|[uUL])?"(?:\\.|[^"\\])*")|((?:u8|[uUL])?'(?:\\.|[^'\\])+')|(^\s*#.*)|"#,
        r"\b(alignas|alignof|asm|auto|bool|break|case|catch|char|char8_t|char16_t|char32_t|class|co_await|co_return|co_yield|concept|const|consteval|constexpr|constinit|const_cast|continue|decltype|default|delete|do|double|dynamic_cast|else|enum|explicit|export|extern|false|final|float|for|friend|goto|if|inline|int|long|mutable|namespace|new|noexcept|nullptr|operator|override|private|protected|public|register|reinterpret_cast|requires|restrict|return|short|signed|sizeof|static|static_assert|static_cast|struct|switch|template|this|thread_local|throw|true|try|typedef|typeid|typename|union|unsigned|using|virtual|void|volatile|wchar_t|while)\b|",
        r"\b([A-Z][A-Z0-9_]+)\b|\b([A-Z][A-Za-z0-9_]*)\b|",
        r"\b(0[xX][0-9a-fA-F']+|\d[\d']*(?:\.\d+)?(?:[eE][+-]?\d+)?)[uUlLfF]*\b"
    ))
    .expect("highlight pattern")
});

fn style(group: usize) -> Style {
    let c = match group {
        1 => Color::DarkGray,
        2 | 3 => Color::Green,
        4 => Color::Magenta,
        5 => return Style::new().fg(Color::Blue).add_modifier(Modifier::BOLD),
        6 => Color::Yellow,
        7 => Color::Cyan,
        _ => Color::LightRed,
    };
    Style::new().fg(c)
}

/// RX_C's groups as RX's: macros take the macro colour, types the type colour.
fn style_c(group: usize) -> Style {
    style(match group {
        6 => 7,
        7 => 6,
        g => g,
    })
}

static RX_JS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(//.*|/\*.*?(?:\*/|$)|^\s*\*(?:[\s/].*)?$)|",
        r#"("(?:\\.|[^"\\])*")|('(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)|(@[A-Za-z_][A-Za-z0-9_]*)|"#,
        r"\b(async|await|break|case|catch|class|const|continue|default|delete|do|else|enum|export|extends|false|finally|for|from|function|if|implements|import|in|instanceof|interface|let|new|null|of|private|protected|public|readonly|return|static|super|switch|this|throw|true|try|type|typeof|undefined|var|void|while|yield)\b|",
        r"\b([A-Z][A-Za-z0-9_]*)\b|()|\b(0[xX][0-9a-fA-F_]+|\d[\d_]*(?:\.\d+)?)\b"
    ))
    .expect("highlight pattern")
});

static RX_GO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(//.*|/\*.*?(?:\*/|$)|^\s*\*(?:[\s/].*)?$)|",
        r#"("(?:\\.|[^"\\])*")|('(?:\\.|[^'\\])*'|`[^`]*`)|()|"#,
        r"\b(break|case|chan|const|continue|default|defer|else|fallthrough|for|func|go|goto|if|import|interface|map|package|range|return|select|struct|switch|type|var|true|false|nil|iota)\b|",
        r"\b([A-Z][A-Za-z0-9_]*)\b|()|\b(0[xXoObB][0-9a-fA-F_]+|\d[\d_]*(?:\.\d+)?)\b"
    ))
    .expect("highlight pattern")
});

/// One line of code as styled spans.
pub fn spans(lang: Lang, line: &str, base: Style) -> Vec<Span<'static>> {
    let (rx, style): (&Regex, fn(usize) -> Style) = if lang.is_c_family() {
        (&RX_C, style_c)
    } else if lang.is_js_family() {
        (&RX_JS, style)
    } else if lang == Lang::Go {
        (&RX_GO, style)
    } else {
        (&RX, style)
    };
    let mut out = Vec::new();
    let mut last = 0;
    for caps in rx.captures_iter(line) {
        let m = caps.get(0).expect("whole match");
        if m.is_empty() {
            continue;
        }
        let group = (1..caps.len())
            .find(|&i| caps.get(i).is_some())
            .unwrap_or(0);
        if m.start() > last {
            out.push(Span::styled(line[last..m.start()].to_string(), base));
        }
        out.push(Span::styled(
            m.as_str().to_string(),
            base.patch(style(group)),
        ));
        last = m.end();
    }
    if last < line.len() {
        out.push(Span::styled(line[last..].to_string(), base));
    }
    out
}

/// What kind of file a path is, for a badge beside it; None for Rust data and unknown files.
pub fn file_badge(lang: Lang, path: &str) -> Option<&'static str> {
    if lang == Lang::Rust {
        return None;
    }
    let ext = path.rsplit_once('.')?.1;
    Some(match ext {
        "c" if lang.is_c_family() => "C",
        "cc" | "cpp" | "cxx" | "c++" | "C" if lang.is_c_family() => "C++",
        "h" if lang == Lang::C => "C 헤더",
        "h" if lang == Lang::Cpp => "헤더",
        "hpp" | "hh" | "hxx" | "h++" | "H" | "ipp" | "tpp" if lang.is_c_family() => "C++ 헤더",
        _ => return extension_badge(ext),
    })
}

fn extension_badge(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "py" | "pyi" => "Python",
        "tcl" | "itcl" => "Tcl",
        "tk" => "Tk",
        "ts" | "mts" | "cts" => "TS",
        "tsx" => "TSX",
        "js" | "mjs" | "cjs" => "JS",
        "jsx" => "JSX",
        "go" => "Go",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(lang: Lang, line: &str) -> Vec<(String, Option<Color>)> {
        spans(lang, line, Style::new())
            .into_iter()
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect()
    }

    #[test]
    fn c_and_cpp_lines() {
        let c = Lang::Cpp;
        assert_eq!(
            kinds(c, "#if defined(KV_FSYNC) // x"),
            [("#if defined(KV_FSYNC) // x".into(), Some(Color::Magenta))]
        );
        let k = kinds(c, "    std::printf(\"%u\\n\", 1'000'000u); /* done */");
        assert!(
            k.contains(&("\"%u\\n\"".into(), Some(Color::Green))),
            "{k:?}"
        );
        assert!(
            k.contains(&("1'000'000u".into(), Some(Color::LightRed))),
            "{k:?}"
        );
        assert!(
            k.contains(&("/* done */".into(), Some(Color::DarkGray))),
            "{k:?}"
        );
        let k = kinds(c, "static_cast<ssize_t>(x) == O_RDWR ? 'x' : u8\"y\";");
        assert_eq!(k[0], ("static_cast".into(), Some(Color::Blue)));
        assert!(k.contains(&("O_RDWR".into(), Some(Color::Cyan))), "{k:?}");
        assert!(k.contains(&("'x'".into(), Some(Color::Green))), "{k:?}");
        assert!(k.contains(&("u8\"y\"".into(), Some(Color::Green))), "{k:?}");
        assert_eq!(
            kinds(c, " * inside a block comment"),
            [(" * inside a block comment".into(), Some(Color::DarkGray))]
        );
        assert_eq!(
            kinds(c, "Request req;")[0],
            ("Request".into(), Some(Color::Yellow))
        );
        // Rust keeps its own rules
        assert_eq!(kinds(Lang::Rust, "#if x")[0].1, None);
    }

    #[test]
    fn badges_only_for_c_family() {
        assert_eq!(file_badge(Lang::Rust, "src/a.c"), None);
        assert_eq!(file_badge(Lang::Cpp, "src/net/http.cc"), Some("C++"));
        assert_eq!(file_badge(Lang::Cpp, "include/kv/storage.h"), Some("헤더"));
        assert_eq!(file_badge(Lang::C, "include/kv/storage.h"), Some("C 헤더"));
        assert_eq!(
            file_badge(Lang::Cpp, "include/kv/lru_cache.hpp"),
            Some("C++ 헤더")
        );
        assert_eq!(file_badge(Lang::C, "src/crc32.c"), Some("C"));
        assert_eq!(file_badge(Lang::Cpp, "CMakeLists.txt"), None);
    }
}
