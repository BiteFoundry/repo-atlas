//! Stage 1 C++ symbol metadata and banner-free summary extraction (owned by Track S1).
use crate::merge::MergedDef;
use atlas_model::schema::{DeclSite, OverrideRef, SymbolMeta};

/// Default comment labels prioritized when stripping decorative banners.
pub const DEFAULT_SUMMARY_LABELS: &[&str] = &["ABSTRACT:", "DESCRIPTION:", "PURPOSE:"];

/// Labels whose block says nothing about what the function does.
const DROPPED: &[&str] = &["HISTORY:", "MODIFICATION HISTORY:", "AUTHOR:", "COPYRIGHT"];

/// Builds optional `SymbolMeta` from a merged C/C++ definition.
pub(crate) fn meta_of(def: &MergedDef) -> Option<SymbolMeta> {
    let m = def.meta.as_deref()?;
    let meta = SymbolMeta {
        access: m.access.clone(),
        qualifiers: (!m.qualifiers.is_empty()).then(|| m.qualifiers.clone()),
        decl_site: m.decl_site.clone().map(|(file, line, col)| DeclSite {
            file,
            line,
            col: (col > 0).then_some(col),
        }),
        overrides: (!m.override_refs.is_empty()).then(|| {
            m.override_refs
                .iter()
                .map(|(symbol, name)| OverrideRef {
                    symbol: symbol.clone(),
                    name: name.clone(),
                })
                .collect()
        }),
    };
    let any = meta.access.is_some()
        || meta.qualifiers.is_some()
        || meta.decl_site.is_some()
        || meta.overrides.is_some();
    any.then_some(meta)
}

/// Cleans raw C/C++ comments, stripping decorative banners and prioritizing configured labels:
/// the text after a label (to the next blank line) comes first, the rest follows, and a
/// history / author / copyright block is left out up to the next label.
pub(crate) fn clean_summary(raw: &str, labels: Option<&[String]>) -> Option<String> {
    let text = crate::doc_comment(raw)?;
    let after = |line: &str, label: &str| -> Option<usize> {
        line.get(..label.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(label))
            .then_some(label.len())
    };
    let label_of = |line: &str| match labels {
        Some(l) => l.iter().find_map(|l| after(line, l)),
        None => DEFAULT_SUMMARY_LABELS.iter().find_map(|l| after(line, l)),
    };
    let (mut front, mut rest) = (Vec::new(), Vec::new());
    // 0: plain text, 1: under a label, 2: under a dropped block
    let mut state = 0;
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            if state == 0 {
                rest.push(line);
            } else if state == 1 {
                state = 0;
            }
        } else if line
            .chars()
            .all(|c| "*-=/#_".contains(c) || c.is_whitespace())
        {
            // a decorative banner line
        } else if let Some(n) = label_of(line) {
            state = 1;
            if !line[n..].trim().is_empty() {
                front.push(line[n..].trim());
            }
        } else if DROPPED.iter().any(|d| after(line, d).is_some()) {
            state = 2;
        } else if state == 1 {
            front.push(line);
        } else if state == 0 {
            rest.push(line);
        }
    }
    let (front, rest) = (front.join("\n"), rest.join("\n"));
    let out = format!("{front}\n\n{}", rest.trim());
    let out = out.trim();
    (!out.is_empty()).then(|| out.to_string())
}

#[cfg(test)]
mod tests {
    use super::clean_summary;

    #[test]
    fn plain_comments_are_unchanged() {
        let raw = "/// Adds two numbers.\n///\n/// Wraps on overflow.";
        assert_eq!(clean_summary(raw, None), crate::doc_comment(raw));
        assert_eq!(clean_summary("/** @file x.h */", None), None);
    }

    #[test]
    fn banners_and_history_go_and_the_label_comes_first() {
        let raw = "/*********************\n * FUNCTION: width\n * -------------------\n * Abstract: Computes the width.\n *   Of a banner.\n *\n * AUTHOR: kim\n * HISTORY:\n *   2001-01-01 kim created\n *********************/";
        assert_eq!(
            clean_summary(raw, None).as_deref(),
            Some("Computes the width.\nOf a banner.\n\nFUNCTION: width")
        );
        assert_eq!(clean_summary("/* ===== */\n// ------", None), None);
    }

    #[test]
    fn configured_labels_replace_the_defaults() {
        let raw = "// ABSTRACT: old style.\n// SYNOPSIS: Opens the door.";
        let labels = ["synopsis:".to_string()];
        assert_eq!(
            clean_summary(raw, Some(&labels)).as_deref(),
            Some("Opens the door.\n\nABSTRACT: old style.")
        );
    }
}
