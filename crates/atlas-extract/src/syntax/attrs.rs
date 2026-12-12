use super::*;

/// Route attribute names (actix-web, also rocket and others; the SCIP symbol tells them apart).
const ROUTE_ATTRS: [&str; 9] = [
    "get", "post", "put", "delete", "patch", "head", "options", "trace", "connect",
];
/// The name clap gives a variant: `GenProto` → `gen-proto`, `GenerateJSONSchema` →
/// `generate-json-schema` (a run of capitals is one word).
pub(super) fn kebab(ident: &str) -> String {
    let chars: Vec<char> = ident.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() {
            let prev = i.checked_sub(1).map(|j| chars[j]);
            let next = chars.get(i + 1);
            let starts_word = prev.is_some_and(|p| {
                p.is_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_uppercase() && next.is_some_and(|n| n.is_lowercase()))
            });
            if starts_word && !out.ends_with('-') {
                out.push('-');
            }
            out.extend(c.to_lowercase());
        } else if c == '_' {
            out.push('-');
        } else {
            out.push(c);
        }
    }
    out.trim_matches('-').to_string()
}

/// A variant's name under `#[command(rename_all = "…")]` (clap's casing names, written any way:
/// `snake_case`, `SCREAMING_SNAKE_CASE`, `lower`, `verbatim`, …). Unknown styles give kebab-case,
/// clap's default.
pub(super) fn renamed(ident: &str, style: Option<&str>) -> String {
    let norm: String = style
        .unwrap_or("kebab")
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .flat_map(char::to_lowercase)
        .collect();
    let words: Vec<String> = kebab(ident).split('-').map(str::to_string).collect();
    let cap = |w: &String| {
        let mut c = w.chars();
        c.next()
            .map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
    };
    match norm.trim_end_matches("case") {
        "snake" => words.join("_"),
        "screamingsnake" => words.join("_").to_uppercase(),
        "camel" => words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.clone() } else { cap(w) })
            .collect(),
        "pascal" => words.iter().map(cap).collect(),
        "lower" => ident.to_lowercase(),
        "upper" => ident.to_uppercase(),
        "verbatim" => ident.to_string(),
        _ => words.join("-"),
    }
}

/// The type a clap field holds: the last path segment, with `Box`, `Option`, `Arc` and `Rc`
/// taken off (`Option<Box<cli::SitesCmd>>` → `SitesCmd`).
pub(super) fn held_type(t: &syn::Type) -> Option<String> {
    held_ident(t).map(ToString::to_string)
}

fn held_ident(t: &syn::Type) -> Option<&syn::Ident> {
    let syn::Type::Path(p) = t else {
        return None;
    };
    let last = p.path.segments.last()?;
    let name = last.ident.to_string();
    if matches!(name.as_str(), "Box" | "Option" | "Arc" | "Rc")
        && let syn::PathArguments::AngleBracketed(a) = &last.arguments
        && let Some(syn::GenericArgument::Type(inner)) = a.args.first()
    {
        return held_ident(inner);
    }
    Some(&last.ident)
}

/// `#[command(…)]` or `#[clap(…)]`
pub(super) fn clap_attr(a: &syn::Attribute) -> bool {
    attr_is(a, "command") || attr_is(a, "clap")
}

pub(super) fn attr_is(a: &syn::Attribute, name: &str) -> bool {
    a.path().segments.last().is_some_and(|s| s.ident == name)
}

/// `name = "value"` (or `name = ident`, as `js_name` allows) inside an attribute's arguments.
pub(super) fn attr_value(a: &syn::Attribute, key: &str) -> Option<String> {
    let syn::Meta::List(l) = &a.meta else {
        return None;
    };
    let toks: Vec<TokenTree> = l.tokens.clone().into_iter().collect();
    toks.windows(3).find_map(|w| match w {
        [TokenTree::Ident(k), TokenTree::Punct(p), v] if k == key && p.as_char() == '=' => {
            match v {
                TokenTree::Literal(v) => syn::parse_str::<syn::LitStr>(&v.to_string())
                    .ok()
                    .map(|s| s.value()),
                TokenTree::Ident(i) => Some(i.to_string()),
                _ => None,
            }
        }
        _ => None,
    })
}

/// Every `key = "value"` inside an attribute's arguments, in order.
fn attr_values(a: &syn::Attribute, key: &str) -> Vec<String> {
    let syn::Meta::List(l) = &a.meta else {
        return Vec::new();
    };
    let toks: Vec<TokenTree> = l.tokens.clone().into_iter().collect();
    toks.windows(3)
        .filter_map(|w| match w {
            [
                TokenTree::Ident(k),
                TokenTree::Punct(p),
                TokenTree::Literal(v),
            ] if k == key && p.as_char() == '=' => syn::parse_str::<syn::LitStr>(&v.to_string())
                .ok()
                .map(|s| s.value()),
            _ => None,
        })
        .collect()
}

pub(super) fn has_flag(a: &syn::Attribute, flag: &str) -> bool {
    let syn::Meta::List(l) = &a.meta else {
        return false;
    };
    l.tokens
        .clone()
        .into_iter()
        .any(|t| matches!(t, TokenTree::Ident(i) if i == flag))
}

pub(super) fn doc_of(attrs: &[syn::Attribute]) -> Option<String> {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|a| attr_is(a, "doc"))
        .filter_map(|a| match &a.meta {
            syn::Meta::NameValue(nv) => match &nv.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) => Some(s.value().trim().to_string()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    atlas_common::source::first_sentence(&lines.join("\n"))
}

impl Walker<'_> {
    pub(super) fn clap_fields(
        &mut self,
        owner: &syn::Ident,
        fields: &syn::Fields,
        tuple_variant: bool,
    ) {
        let mut children = Vec::new();
        let mut parsers = Vec::new();
        for field in fields {
            if (tuple_variant
                || field
                    .attrs
                    .iter()
                    .any(|a| clap_attr(a) && (has_flag(a, "flatten") || has_flag(a, "subcommand"))))
                && let Some(child) = held_ident(&field.ty)
            {
                children.push(self.pos(child.span().start()));
            }
            for attr in field
                .attrs
                .iter()
                .filter(|a| attr_is(a, "arg") || attr_is(a, "clap"))
            {
                if let Ok(items) = attr.parse_args_with(
                    syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
                ) {
                    for item in items {
                        if let syn::Meta::NameValue(kv) = item
                            && kv.path.is_ident("value_parser")
                            && let syn::Expr::Path(p) = kv.value
                            && let Some(last) = p.path.segments.last()
                        {
                            parsers.push((
                                self.pos(kv.path.span().start()),
                                self.pos(last.ident.span().start()),
                            ));
                        }
                    }
                }
            }
        }
        if !children.is_empty() || !parsers.is_empty() {
            self.out.clap_fields.push(ClapFields {
                owner: self.pos(owner.span().start()),
                children,
                parsers,
            });
        }
    }

    /// `#[get("/path")]` and `#[route("/path", method = "GET", method = "POST")]`.
    pub(super) fn attr_route(&mut self, attrs: &[syn::Attribute], ident: &syn::Ident) {
        for a in attrs {
            let Some(last) = a.path().segments.last() else {
                continue;
            };
            let name = last.ident.to_string();
            let syn::Meta::List(l) = &a.meta else {
                continue;
            };
            let Some(TokenTree::Literal(lit)) = l.tokens.clone().into_iter().next() else {
                continue;
            };
            let Ok(path) = syn::parse_str::<syn::LitStr>(&lit.to_string()) else {
                continue;
            };
            let verbs = if name == "route" {
                attr_values(a, "method")
            } else if ROUTE_ATTRS.contains(&name.as_str()) {
                vec![name.to_uppercase()]
            } else {
                continue;
            };
            if verbs.is_empty() {
                continue;
            }
            self.out.attr_routes.push(AttrRoute {
                attr_at: self.pos(last.ident.span().start()),
                at: self.pos(ident.span().start()),
                verbs,
                path: path.value(),
            });
        }
    }

    /// `owner`: the type of a `#[wasm_bindgen] impl` block the function is in.
    pub(super) fn exports(
        &mut self,
        attrs: &[syn::Attribute],
        ident: &syn::Ident,
        owner: Option<&str>,
    ) {
        let wasm = attrs.iter().find(|a| attr_is(a, "wasm_bindgen"));
        if wasm.is_some() || owner.is_some() {
            let name = wasm
                .and_then(|a| attr_value(a, "js_name"))
                .unwrap_or_else(|| ident.to_string());
            let label = match owner {
                Some(t) if wasm.is_some_and(|a| has_flag(a, "constructor")) => format!("new {t}"),
                Some(t) => format!("{t}.{name}"),
                None => name,
            };
            self.out.exports.push(Export {
                at: self.pos(ident.span().start()),
                label,
                verb: "WASM",
            });
        } else if attrs
            .iter()
            .any(|a| attr_is(a, "no_mangle") || (attr_is(a, "unsafe") && has_flag(a, "no_mangle")))
        {
            self.out.exports.push(Export {
                at: self.pos(ident.span().start()),
                label: ident.to_string(),
                verb: "C",
            });
        }
    }
}
