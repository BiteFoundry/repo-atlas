use super::{BTreeMap, Path, PathBuf, Scope, Unit};
use regex::Regex;
use std::sync::LazyLock;

type Header = (bool, String);

// A block comment is one space, even when it spans physical lines. Keep quoted
// text intact so that comment delimiters inside literals don't consume directives.
fn lines(source: &str) -> impl Iterator<Item = String> + '_ {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\x22(?:\\.|[^\x22\\\n])*\x22|'(?:\\.|[^'\\\n])*'|//[^\n]*|(?s:/\*.*?\*/)|\n|\z",
        )
        .unwrap()
    });
    let mut tokens = TOKENS.find_iter(source);
    let mut pos = 0;
    std::iter::from_fn(move || {
        while pos < source.len() {
            let start = pos;
            let mut line = String::new();
            for token in tokens.by_ref() {
                line.push_str(&source[pos..token.start()]);
                pos = token.end();
                match token.as_str() {
                    "\n" | "" => break,
                    t if t.starts_with('/') => line.push(' '),
                    t => line.push_str(t),
                }
            }
            let continued = |l: &str| l.trim_ascii_end().ends_with('\\');
            if source[start..pos].lines().any(continued) {
                return None;
            }
            if !line.trim_ascii().is_empty() {
                return Some(line);
            }
        }
        None
    })
}

fn leading_includes(path: &Path, scope: &Scope) -> Vec<Header> {
    let source = scope.read_to_string(path).unwrap_or_default();
    lines(&source)
        .map_while(|line| {
            let arg = directive(&line)?
                .strip_prefix("include")?
                .trim_ascii_start();
            let quoted = arg.starts_with('"');
            let close = if quoted { '"' } else { '>' };
            (arg.starts_with(['"', '<']) && arg[1..].find(close)? + 2 == arg.len())
                .then(|| (quoted, arg.to_owned()))
        })
        .collect()
}

fn directive(line: &str) -> Option<&str> {
    Some(line.trim_ascii().strip_prefix('#')?.trim_ascii_start())
}

fn guarded(source: &str) -> bool {
    if ["__COUNTER__", "__BASE_FILE__", "__INCLUDE_LEVEL__"]
        .iter()
        .any(|m| source.contains(m))
    {
        return false;
    }
    let source = source.replace("\\\r\n", "").replace("\\\n", "");
    let mut lines = lines(&source);
    fn words(line: &str) -> Vec<&str> {
        directive(line)
            .unwrap_or("")
            .split_ascii_whitespace()
            .collect()
    }
    let first = lines.next().unwrap_or_default();
    let first = words(&first);
    if first == ["pragma", "once"] {
        return true;
    }
    let ["ifndef", guard] = first.as_slice() else {
        return false;
    };
    if words(&lines.next().unwrap_or_default()) != ["define", *guard] {
        return false;
    }
    closes_guard(lines, guard)
}

fn closes_guard(mut lines: impl Iterator<Item = String>, guard: &str) -> bool {
    let mut depth = 1;
    while let Some(line) = lines.next() {
        let Some(d) = directive(&line) else {
            continue;
        };
        let name = d.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap();
        let arg = d[name.len()..].trim_ascii();
        match name {
            "if" | "ifdef" | "ifndef" => depth += 1,
            "elif" | "else" if depth == 1 => return false,
            "undef" if arg == guard => return false,
            "endif" if depth == 1 => return arg.is_empty() && lines.next().is_none(),
            "endif" => depth -= 1,
            _ => {}
        }
    }
    false
}

fn valid_header(
    name: &str,
    units: &[Unit],
    matches: &[usize],
    dirs: &[PathBuf],
    scope: &Scope,
) -> bool {
    let name = &name[1..name.len() - 1];
    let Some(header) = dirs.iter().map(|d| d.join(name)).find(|p| scope.exists(p)) else {
        return false;
    };
    let header = scope.normalize(&header);
    matches.iter().all(|&i| {
        let local = units[i].file.parent().unwrap().join(name);
        !scope.exists(&local) || scope.normalize(&local) == header
    }) && scope.read_to_string(&header).is_ok_and(|s| guarded(&s))
}

pub(super) fn select_leading_prefix(
    units: &[Unit],
    indices: &[usize],
    dirs: &[PathBuf],
    scope: &Scope,
) -> Option<(String, Vec<usize>)> {
    let sequences: Vec<_> = indices
        .iter()
        .map(|&i| leading_includes(&units[i].file, scope))
        .collect();
    let mut groups: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (&i, seq) in indices.iter().zip(&sequences) {
        if let Some(first) = seq.iter().position(|h| h.0) {
            for len in first + 1..=seq.len() {
                groups.entry(&seq[..len]).or_default().push(i);
            }
        }
    }
    let thresholds = super::PERCENTAGES.map(|p| (p * indices.len()).div_ceil(100).max(2));
    let mut prefixes: Vec<_> = groups
        .into_iter()
        .filter(|(_, m)| thresholds.iter().any(|&n| m.len() >= n))
        .collect();
    prefixes.sort_by_key(|(seq, m)| std::cmp::Reverse((seq.len(), m.len())));
    let (seq, matches) = prefixes.into_iter().find(|(seq, matches)| {
        seq.iter()
            .all(|(quoted, h)| !quoted || valid_header(h, units, matches, dirs, scope))
    })?;
    let text = seq.iter().map(|(_, h)| format!("#include {h}\n")).collect();
    Some((text, matches))
}
