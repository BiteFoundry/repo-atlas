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

/// The `//!` lines at the top of a function's body (inner doc comments; rust-analyzer's SCIP
/// documentation leaves them out), without the marker.
pub fn inner_doc(code: &str) -> Option<String> {
    let mut lines = code.lines().skip_while(|l| !l.trim_end().ends_with('{'));
    lines.next()?;
    let doc: Vec<&str> = lines
        .map(str::trim)
        .take_while(|l| l.starts_with("//!"))
        .map(|l| {
            l["//!".len()..]
                .strip_prefix(' ')
                .unwrap_or(&l["//!".len()..])
        })
        .collect();
    let doc = doc.join("\n");
    (!doc.trim().is_empty()).then_some(doc)
}

/// The first paragraph of a doc comment, on one line, when it says more than its first sentence
/// (what [`first_sentence`] gives for the summary). Markdown is left as written.
pub fn first_paragraph(doc: &str) -> Option<String> {
    let para = doc
        .trim()
        .split("\n\n")
        .next()?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if para.is_empty() || para.starts_with("```") || Some(&para) == first_sentence(doc).as_ref() {
        return None;
    }
    Some(para)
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

    #[test]
    fn inner_doc_comments_at_the_top_of_a_body() {
        assert_eq!(
            inner_doc(
                "fn f()\nwhere\n    T: X,\n{\n    //! Inner doc.\n    //!\n    //! More.\n    g();\n}"
            ),
            Some("Inner doc.\n\nMore.".into())
        );
        assert_eq!(inner_doc("fn f() {\n    // plain\n    //! late\n}"), None);
        assert_eq!(inner_doc("fn f();"), None);
    }

    #[test]
    fn first_paragraphs_only_when_longer_than_the_sentence() {
        assert_eq!(
            first_paragraph("Checks an item. Names must\nnot be empty.\n\nMore."),
            Some("Checks an item. Names must not be empty.".into())
        );
        assert_eq!(first_paragraph("Uses v1.2 rules\nfor all.\n\nMore"), None);
        assert_eq!(first_paragraph("```\ncode\n```"), None);
    }
}
