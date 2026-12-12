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
