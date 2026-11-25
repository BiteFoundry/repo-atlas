//! Cutting an item out of a source file by its SCIP range.
use crate::index::Range;

/// One item's text: the lines the range spans, the leading comments dropped and the common
/// indentation removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// 1-based line of the first kept line (the attributes or the signature)
    pub line: u32,
    pub code: String,
    /// attribute lines before the signature (`#[test]`, `#[cfg(test)]`, …), joined
    pub attrs: String,
}

/// A line that only holds a comment, or a blank line.
fn comment_only(line: &str, in_block: &mut bool) -> bool {
    let t = line.trim();
    if *in_block {
        if let Some(i) = t.find("*/") {
            *in_block = false;
            return t[i + 2..].trim().is_empty();
        }
        return true;
    }
    if t.is_empty() || t.starts_with("//") {
        return true;
    }
    if t.starts_with("/*") {
        match t.find("*/") {
            Some(i) => t[i + 2..].trim().is_empty(),
            None => {
                *in_block = true;
                true
            }
        }
    } else {
        false
    }
}

pub fn cut(lines: &[&str], range: Range) -> Option<Item> {
    let (first, last) = (range.start.line as usize, range.end.line as usize);
    if first > last || last >= lines.len() {
        return None;
    }
    let mut taken: Vec<String> = Vec::with_capacity(last - first + 1);
    for (i, l) in lines[first..=last].iter().enumerate() {
        let mut l = l.to_string();
        if i == last - first {
            let end = (range.end.col as usize).min(l.len());
            l.truncate(if l.is_char_boundary(end) {
                end
            } else {
                l.len()
            });
        }
        if i == 0 {
            let start = (range.start.col as usize).min(l.len());
            if l.is_char_boundary(start) {
                l = format!("{}{}", " ".repeat(start), &l[start..]);
            }
        }
        taken.push(l);
    }
    let mut in_block = false;
    let skip = taken
        .iter()
        .take_while(|l| comment_only(l, &mut in_block))
        .count();
    let kept = &taken[skip..];
    if kept.is_empty() {
        return None;
    }
    let indent = kept
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let code: Vec<&str> = kept
        .iter()
        .map(|l| {
            if l.len() >= indent {
                &l[indent..]
            } else {
                l.trim_start()
            }
        })
        .collect();
    let attrs = code
        .iter()
        .take_while(|l| {
            let t = l.trim_start();
            t.starts_with("#[") || t.starts_with("//") || t.is_empty()
        })
        .map(|l| l.trim())
        .collect::<Vec<_>>()
        .join(" ");
    Some(Item {
        line: (first + skip + 1) as u32,
        code: code.join("\n").trim_end().to_string(),
        attrs,
    })
}

/// The first sentence of a doc comment, on one line. Markdown is left as written.
pub fn first_sentence(doc: &str) -> Option<String> {
    let para = doc
        .trim()
        .split("\n\n")
        .next()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if para.is_empty() || para.starts_with("```") {
        return None;
    }
    let mut end = para.len();
    let b = para.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'.' && (i + 1 == b.len() || b[i + 1] == b' ') {
            end = i + 1;
            break;
        }
    }
    Some(para[..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::Pos;

    #[test]
    fn cuts_items_without_their_doc_comments() {
        let src = "impl A {\n    /// Docs.\n    /// More.\n    #[inline]\n    fn f(&self) {\n        g();\n    }\n}";
        let lines: Vec<&str> = src.lines().collect();
        let r = Range {
            start: Pos { line: 1, col: 4 },
            end: Pos { line: 6, col: 5 },
        };
        let it = cut(&lines, r).expect("item");
        assert_eq!(it.line, 4);
        assert_eq!(it.code, "#[inline]\nfn f(&self) {\n    g();\n}");
        assert_eq!(it.attrs, "#[inline]");
    }

    #[test]
    fn first_sentences() {
        assert_eq!(
            first_sentence("Checks an item. Names must\nnot be empty."),
            Some("Checks an item.".into())
        );
        assert_eq!(
            first_sentence("Uses v1.2 rules\nfor all.\n\nMore"),
            Some("Uses v1.2 rules for all.".into())
        );
        assert_eq!(first_sentence("```\ncode\n```"), None);
    }
}
