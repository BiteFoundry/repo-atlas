use super::*;

impl Walker<'_> {
    /// Parses `tokio::select!` / `futures::select!` branches (`biased;`, `else =>`, `complete =>`,
    /// `default =>`, `pat = future [, if guard] => body`) and visits their futures, guards and
    /// bodies so calls and conditions inside `select!` are extracted.
    pub(super) fn visit_select(&mut self, m: &syn::Macro) -> bool {
        let Ok(arms) = parse_select_arms(m.tokens.clone()) else {
            return false;
        };
        for arm in arms {
            self.strings_in(arm.pat_tokens);
            let label = match (&arm.future, &arm.guard, &arm.fallback_kw) {
                (Some(fut), Some(guard), _) => format!(
                    "[select: {} if {}]",
                    one_line(&self.text(fut.span())),
                    one_line(&self.text(guard.span()))
                ),
                (Some(fut), None, _) => format!("[select: {}]", one_line(&self.text(fut.span()))),
                (None, _, Some(kw)) => format!("[select: {kw}]"),
                _ => "[select]".to_string(),
            };
            let body_range = self.range(arm.body.span());
            self.out.conds.push(make_cond(body_range, label, None));
            if let Some(fut) = &arm.future {
                self.visit_expr(fut);
            }
            if let Some(guard) = &arm.guard {
                self.visit_expr(guard);
            }
            self.visit_expr(&arm.body);
        }
        true
    }
}

struct SelectArm {
    pat_tokens: TokenStream,
    future: Option<syn::Expr>,
    guard: Option<syn::Expr>,
    fallback_kw: Option<String>,
    body: syn::Expr,
}

pub(super) fn is_select_macro(m: &syn::Macro) -> bool {
    let segs = path_segments(&m.path);
    let Some(last) = segs.last() else {
        return false;
    };
    if !matches!(last.as_str(), "select" | "select_biased") {
        return false;
    }
    segs.len() == 1
        || segs
            .first()
            .is_some_and(|f| matches!(f.as_str(), "tokio" | "futures" | "futures_util"))
}

fn parse_select_body(input: syn::parse::ParseStream) -> syn::Result<syn::Expr> {
    let expr = parse_branch_expr(input)?;
    if input.peek(syn::Token![,]) {
        let _: syn::Token![,] = input.parse()?;
    }
    Ok(expr)
}

fn parse_branch_expr(input: syn::parse::ParseStream) -> syn::Result<syn::Expr> {
    let expr = if input.peek(syn::token::Brace) {
        syn::Expr::Block(input.parse()?)
    } else if input.peek(syn::Token![if]) {
        syn::Expr::If(input.parse()?)
    } else if input.peek(syn::Token![match]) {
        syn::Expr::Match(input.parse()?)
    } else if input.peek(syn::Token![loop]) {
        syn::Expr::Loop(input.parse()?)
    } else if input.peek(syn::Token![while]) {
        syn::Expr::While(input.parse()?)
    } else if input.peek(syn::Token![for]) {
        syn::Expr::ForLoop(input.parse()?)
    } else if input.peek(syn::Token![unsafe]) && input.peek2(syn::token::Brace) {
        syn::Expr::Unsafe(input.parse()?)
    } else if input.peek(syn::Token![async])
        && (input.peek2(syn::token::Brace) || input.peek2(syn::Token![move]))
    {
        syn::Expr::Async(input.parse()?)
    } else {
        input.parse()?
    };
    Ok(expr)
}

fn fallback(input: syn::parse::ParseStream) -> syn::Result<Option<SelectArm>> {
    let keyword = if input.peek(syn::Token![else]) && input.peek2(syn::Token![=>]) {
        let _: syn::Token![else] = input.parse()?;
        "else".into()
    } else if input.peek(syn::Ident) && input.peek2(syn::Token![=>]) {
        let kw: syn::Ident = input.parse()?;
        if kw != "complete" && kw != "default" {
            return Err(syn::Error::new(kw.span(), "unexpected select branch"));
        }
        kw.to_string()
    } else {
        return Ok(None);
    };
    let _: syn::Token![=>] = input.parse()?;
    let body = parse_select_body(input)?;
    Ok(Some(SelectArm {
        pat_tokens: TokenStream::new(),
        future: None,
        guard: None,
        fallback_kw: Some(keyword),
        body,
    }))
}

fn parse_guard(input: syn::parse::ParseStream) -> syn::Result<Option<syn::Expr>> {
    let guard = if input.peek(syn::Token![,]) && input.peek2(syn::Token![if]) {
        let _: syn::Token![,] = input.parse()?;
        let _: syn::Token![if] = input.parse()?;
        Some(input.parse::<syn::Expr>()?)
    } else if input.peek(syn::Token![if]) {
        let _: syn::Token![if] = input.parse()?;
        Some(input.parse::<syn::Expr>()?)
    } else {
        if input.peek(syn::Token![,]) && input.peek2(syn::Token![=>]) {
            let _: syn::Token![,] = input.parse()?;
        }
        None
    };
    Ok(guard)
}

fn parse_select_arms(tokens: TokenStream) -> syn::Result<Vec<SelectArm>> {
    use syn::parse::Parser;
    let parser = |input: syn::parse::ParseStream| -> syn::Result<Vec<SelectArm>> {
        if input.peek(syn::Ident) && input.peek2(syn::Token![;]) {
            let kw: syn::Ident = input.parse()?;
            if kw != "biased" {
                return Err(syn::Error::new(kw.span(), "expected `biased;`"));
            }
            let _: syn::Token![;] = input.parse()?;
        }
        let mut arms = Vec::new();
        while !input.is_empty() {
            let _ = input.call(syn::Attribute::parse_outer)?;
            if let Some(arm) = fallback(input)? {
                arms.push(arm);
                continue;
            }
            let pat = syn::Pat::parse_multi_with_leading_vert(input)?;
            let _: syn::Token![=] = input.parse()?;
            let future: syn::Expr = input.parse()?;
            let guard = parse_guard(input)?;
            let _: syn::Token![=>] = input.parse()?;
            let body = parse_select_body(input)?;
            arms.push(SelectArm {
                pat_tokens: pat.to_token_stream(),
                future: Some(future),
                guard,
                fallback_kw: None,
                body,
            });
        }
        Ok(arms)
    };
    parser.parse2(tokens)
}
