use super::*;

/// The last segment of an attribute's path: `#[rmcp::tool(…)]` → `tool`.
fn attr_name(a: &syn::Attribute) -> String {
    a.path()
        .segments
        .last()
        .map(|s| s.ident.to_string())
        .unwrap_or_default()
}

/// A tool method of an rmcp `#[tool_router]` impl: `#[tool(name = "x", description = "…")]`.
#[derive(Debug)]
pub(super) struct ToolFn {
    /// where the method's name is written
    at: Pos,
    /// where the `#[tool]` attribute is written
    attr_line: u32,
    name: String,
    desc: Option<String>,
}

struct Rmcp<'t> {
    lines: &'t [&'t str],
    out: Vec<ToolFn>,
}

impl Rmcp<'_> {
    fn pos(&self, lc: proc_macro2::LineColumn) -> Pos {
        span_pos(self.lines, lc)
    }
}

impl AstFacts {
    pub(super) fn collect_rmcp(&mut self, file: &syn::File, lines: &[&str]) {
        use syn::visit::Visit as _;
        let mut v = Rmcp {
            lines,
            out: Vec::new(),
        };
        v.visit_file(file);
        self.tools = v.out;
    }
}

fn tool_options(attr: &syn::Attribute) -> (Option<String>, Option<String>) {
    let (mut name, mut desc) = (None, None);
    if let syn::Meta::List(list) = &attr.meta
        && let Ok(args) = list.parse_args_with(
            syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
        )
    {
        for a in args {
            if let syn::Meta::NameValue(nv) = a
                && let syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) = &nv.value
            {
                if nv.path.is_ident("name") {
                    name = Some(s.value());
                } else if nv.path.is_ident("description") {
                    desc = Some(s.value());
                }
            }
        }
    }
    (name, desc)
}

impl<'ast> syn::visit::Visit<'ast> for Rmcp<'_> {
    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if i.attrs.iter().any(|a| attr_name(a) == "tool_router") {
            for item in &i.items {
                let syn::ImplItem::Fn(m) = item else { continue };
                let Some(attr) = m.attrs.iter().find(|a| attr_name(a) == "tool") else {
                    continue;
                };
                let (name, desc) = tool_options(attr);
                // without a description, rmcp uses the doc comment
                let desc = desc.or_else(|| {
                    let doc: Vec<String> = m
                        .attrs
                        .iter()
                        .filter(|a| a.path().is_ident("doc"))
                        .filter_map(|a| match &a.meta {
                            syn::Meta::NameValue(syn::MetaNameValue {
                                value:
                                    syn::Expr::Lit(syn::ExprLit {
                                        lit: syn::Lit::Str(s),
                                        ..
                                    }),
                                ..
                            }) => Some(s.value().trim().to_string()),
                            _ => None,
                        })
                        .collect();
                    (!doc.is_empty()).then(|| doc.join("\n"))
                });
                use syn::spanned::Spanned;
                self.out.push(ToolFn {
                    at: self.pos(m.sig.ident.span().start()),
                    attr_line: self.pos(attr.span().start()).line,
                    name: name.unwrap_or_else(|| m.sig.ident.to_string()),
                    desc,
                });
            }
        }
        syn::visit::visit_item_impl(self, i);
    }
}

pub(super) fn rmcp(ctx: &Ctx, f: &mut Found, seen: &mut HashSet<String>) {
    for (doc, syn) in ctx
        .syntax
        .iter()
        .enumerate()
        .filter_map(|(doc, s)| Some((doc, s.as_ref()?)))
    {
        let path = &ctx.ix.documents[doc].path;
        for t in &syn.mcp.tools {
            // a method outside the graph (test code) is not an entry point
            let Some(root) = ctx.def_at(doc, t.at) else {
                continue;
            };
            if !seen.insert(t.name.clone()) {
                continue;
            }
            let desc = t
                .desc
                .as_deref()
                .and_then(atlas_common::source::first_sentence)
                .or_else(|| ctx.summary(root));
            push(
                ctx,
                f,
                t.name.clone(),
                root,
                desc,
                format!("{path}:{}", t.attr_line + 1),
            );
        }
    }
}
