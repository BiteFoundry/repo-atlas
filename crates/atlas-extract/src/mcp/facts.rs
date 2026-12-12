use super::*;

/// The string values a `#[serde(…)]` attribute gives its keys: `tag = "method"`, `rename = "x"`.
pub(super) fn serde_keys(attrs: &[syn::Attribute]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for a in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        let _ = a.parse_nested_meta(|m| {
            let key = m
                .path
                .get_ident()
                .map(|i| i.to_string())
                .unwrap_or_default();
            if let Ok(v) = m.value()
                && let Ok(s) = v.parse::<syn::LitStr>()
            {
                out.push((key, s.value()));
            } else if m.input.peek(syn::token::Paren) {
                // a nested list (`rename(serialize = "a")`): skip it
                let _ = m.input.parse::<proc_macro2::Group>();
            }
            Ok(())
        });
    }
    out
}

#[derive(Debug, Default)]
pub(crate) struct AstFacts {
    pub(super) tagged: Vec<(Pos, String, String, &'static str)>,
    pub(super) tools: Vec<ToolFn>,
    pub(super) routes: Vec<ManualRoute>,
    pub(super) types: Vec<TypeRoute>,
    pub(super) impls: Vec<ToolImpl>,
}

pub(crate) fn ast_facts(file: &syn::File, text: &str, lines: &[&str]) -> AstFacts {
    use syn::visit::Visit as _;

    struct V<'t> {
        lines: &'t [&'t str],
        out: Vec<(Pos, String, String, &'static str)>,
    }

    impl<'ast> syn::visit::Visit<'ast> for V<'_> {
        fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
            if serde_keys(&e.attrs)
                .iter()
                .any(|(k, v)| k == "tag" && v == "method")
            {
                for v in &e.variants {
                    let method = serde_keys(&v.attrs)
                        .into_iter()
                        .find(|(k, _)| k == "rename")
                        .and_then(|(_, m)| match m.as_str() {
                            "tools/call" => Some("tools/call"),
                            "tools/list" => Some("tools/list"),
                            _ => None,
                        });
                    if let Some(method) = method {
                        let at = span_pos(self.lines, v.ident.span().start());
                        self.out
                            .push((at, e.ident.to_string(), v.ident.to_string(), method));
                    }
                }
            }
            syn::visit::visit_item_enum(self, e);
        }
    }
    let mut facts = AstFacts::default();
    if text.contains("tag = \"method\"") && text.contains("\"tools/") {
        let mut v = V {
            lines,
            out: Vec::new(),
        };
        v.visit_file(file);
        facts.tagged = v.out;
    }
    if text.contains("tool_router") {
        facts.collect_rmcp(file, lines);
    }
    const MARKS: [&str; 4] = ["ToolRoute", "with_route", "_tool::<", "ToolBase"];
    if MARKS.iter().any(|m| text.contains(m)) {
        facts.collect_manual(file, lines);
    }
    facts
}
