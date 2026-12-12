use super::*;
use proc_macro2::{Delimiter, Spacing};

pub(super) fn expression_macro(name: &str) -> bool {
    is_format_macro_name(name)
        || matches!(
            name,
            "assert"
                | "assert_eq"
                | "assert_ne"
                | "debug_assert"
                | "debug_assert_eq"
                | "debug_assert_ne"
                | "dbg"
                | "vec"
                | "matches"
                | "format_args"
        )
}

fn is_format_macro_name(name: &str) -> bool {
    matches!(
        name,
        "format"
            | "format_args"
            | "print"
            | "println"
            | "eprint"
            | "eprintln"
            | "write"
            | "writeln"
    ) || is_log_format_macro_name(name)
}

fn is_expr_start(trees: &[TokenTree], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    match &trees[idx - 1] {
        TokenTree::Punct(p) => matches!(
            p.as_char(),
            ',' | '=' | ':' | ';' | '>' | '&' | '!' | '+' | '-' | '*' | '/' | '%' | '|' | '^'
        ),
        TokenTree::Ident(id) => matches!(
            id.to_string().as_str(),
            "move" | "async" | "return" | "match" | "if" | "else" | "mut" | "ref" | "in"
        ),
        _ => false,
    }
}

fn closure_start(trees: &[TokenTree], i: usize) -> Option<usize> {
    if !is_expr_start(trees, i) {
        return None;
    }
    let mut k = i;
    while let Some(TokenTree::Ident(id)) = trees.get(k) {
        if id == "async" || id == "move" {
            k += 1;
        } else {
            break;
        }
    }
    if let Some(TokenTree::Punct(p1)) = trees.get(k)
        && p1.as_char() == '|'
    {
        return closure_body_start(trees, k);
    }
    None
}

fn closure_body_start(trees: &[TokenTree], k: usize) -> Option<usize> {
    if let Some(TokenTree::Punct(p2)) = trees.get(k + 1)
        && p2.as_char() == '|'
    {
        Some(k + 2)
    } else {
        // Scan for matching closing `|` of closure parameters.
        let mut j = k + 1;
        let mut angle = 0usize;
        let mut found_end = None;
        while j < trees.len() {
            match &trees[j] {
                TokenTree::Punct(p) if p.as_char() == '<' => angle += 1,
                TokenTree::Punct(p) if p.as_char() == '>' => {
                    angle = angle.saturating_sub(1);
                }
                TokenTree::Punct(p) if p.as_char() == ';' && angle == 0 => break,
                TokenTree::Punct(p) if p.as_char() == '|' && angle == 0 => {
                    found_end = Some(j + 1);
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        found_end
    }
}

fn closure_body(trees: &[TokenTree], mut bs: usize) -> (usize, usize) {
    // Skip optional `-> RetTy` before `{ ... }`
    if let (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) =
        (trees.get(bs), trees.get(bs + 1))
        && a.as_char() == '-'
        && a.spacing() == Spacing::Joint
        && b.as_char() == '>'
    {
        let mut j = bs + 2;
        while j < trees.len() {
            if matches!(&trees[j], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace) {
                bs = j;
                break;
            }
            j += 1;
        }
    }
    let end_idx = if matches!(&trees[bs], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
    {
        bs
    } else {
        let mut j = bs;
        while j + 1 < trees.len() {
            if matches!(&trees[j + 1], TokenTree::Punct(p) if matches!(p.as_char(), ',' | ';')) {
                break;
            }
            j += 1;
        }
        j
    };
    (bs, end_idx)
}

fn turbofish_end(trees: &[TokenTree], i: usize) -> Option<usize> {
    // Turbofish: `ident::<...>(...)`
    if let (Some(TokenTree::Punct(c1)), Some(TokenTree::Punct(c2)), Some(TokenTree::Punct(lt))) =
        (trees.get(i + 1), trees.get(i + 2), trees.get(i + 3))
        && c1.as_char() == ':'
        && c1.spacing() == Spacing::Joint
        && c2.as_char() == ':'
        && lt.as_char() == '<'
    {
        let mut depth = 1usize;
        let mut j = i + 4;
        while j < trees.len() && depth > 0 {
            if let TokenTree::Punct(p) = &trees[j] {
                if p.as_char() == '<' {
                    depth += 1;
                } else if p.as_char() == '>' {
                    depth -= 1;
                }
            }
            j += 1;
        }
        return (depth == 0).then_some(j);
    }
    None
}

fn call_args(trees: &[TokenTree], i: usize) -> Option<(usize, &proc_macro2::Group)> {
    let prev_is_item_kw = i > 0
        && matches!(
            &trees[i - 1],
            TokenTree::Ident(prev)
                if matches!(
                    prev.to_string().as_str(),
                    "fn" | "struct" | "enum" | "trait" | "union" | "mod" | "type"
                )
        );
    if prev_is_item_kw {
        return None;
    }
    if let Some(TokenTree::Group(g)) = trees.get(i + 1)
        && g.delimiter() == Delimiter::Parenthesis
    {
        return Some((i + 1, g));
    }
    let j = turbofish_end(trees, i)?;
    if let Some(TokenTree::Group(g)) = trees.get(j)
        && g.delimiter() == Delimiter::Parenthesis
    {
        return Some((j, g));
    }
    None
}

impl Walker<'_> {
    pub(super) fn scan_macro_callables(
        &mut self,
        ts: TokenStream,
        enclosing_call: Option<Pos>,
        immediately_called: bool,
    ) {
        let trees: Vec<TokenTree> = ts.into_iter().collect();

        // If inside a call's parenthesized argument list, record bare path / cast / `Some(path)`
        // callback arguments (e.g. `assert!(items.iter().any(check))`).
        if let Some(callee_at) = enclosing_call {
            for arg in trees.split(|t| matches!(t, TokenTree::Punct(p) if p.as_char() == ',')) {
                if let Some(arg_pos) = self.macro_callback_arg_pos(arg) {
                    self.out
                        .callable
                        .macro_callback_refs
                        .push((callee_at, arg_pos));
                }
            }
        }

        let mut i = 0;
        while i < trees.len() {
            // Check for closure: `[async] [move] || body` or `[async] [move] |params| body`
            if let Some(start) = closure_start(&trees, i).filter(|&start| start < trees.len()) {
                let (bs, end_idx) = closure_body(&trees, start);
                let range = Range {
                    start: self.pos(trees[i].span().start()),
                    end: self.pos(trees[end_idx].span().end()),
                };
                self.out.callable.macro_closures.push(MacroClosure {
                    range,
                    arg_of: enclosing_call,
                    immediately_called,
                });
                // Scan tokens of the closure body for direct calls / nested closures.
                let body_stream: TokenStream = trees[bs..=end_idx].iter().cloned().collect();
                self.scan_macro_callables(body_stream, None, false);
                i = end_idx + 1;
                continue;
            }
            // Direct call head: `ident(...)` or `ident::<...>(...)`
            if let TokenTree::Ident(ident) = &trees[i]
                && let Some((j, g)) = call_args(&trees, i)
            {
                let at = self.pos(ident.span().start());
                self.out.callable.macro_call_heads.push(at);
                self.scan_macro_callables(g.stream(), Some(at), false);
                i = j + 1;
                continue;
            }

            if let TokenTree::Group(g) = &trees[i] {
                let iife = g.delimiter() == Delimiter::Parenthesis
                    && matches!(
                        trees.get(i + 1),
                        Some(TokenTree::Group(next)) if next.delimiter() == Delimiter::Parenthesis
                    );
                self.scan_macro_callables(g.stream(), None, iife);
            }
            i += 1;
        }
    }

    fn macro_callback_arg_pos(&self, mut arg: &[TokenTree]) -> Option<Pos> {
        loop {
            // Strip leading `&` / `mut`
            if let Some(TokenTree::Punct(p)) = arg.first()
                && p.as_char() == '&'
            {
                arg = &arg[1..];
                if let Some(TokenTree::Ident(id)) = arg.first()
                    && id == "mut"
                {
                    arg = &arg[1..];
                }
                continue;
            }
            // Strip outer parens
            if arg.len() == 1
                && let TokenTree::Group(g) = &arg[0]
                && g.delimiter() == Delimiter::Parenthesis
            {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                return self.macro_callback_arg_pos(&inner);
            }
            // Strip `Some(inner)` / `Ok(inner)` / `black_box(inner)` wrapper
            if arg.len() == 2
                && let (TokenTree::Ident(id), TokenTree::Group(g)) = (&arg[0], &arg[1])
                && matches!(id.to_string().as_str(), "Some" | "Ok" | "black_box")
                && g.delimiter() == Delimiter::Parenthesis
            {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                return self.macro_callback_arg_pos(&inner);
            }
            break;
        }
        // Strip trailing `as ...` cast
        let path_part = match arg
            .iter()
            .position(|t| matches!(t, TokenTree::Ident(id) if id == "as"))
        {
            Some(as_idx) => &arg[..as_idx],
            None => arg,
        };
        if path_part.is_empty() {
            return None;
        }
        // Must be a pure path: `ident` or `a::b::ident` (no `(` call, no operators)
        let mut last_ident = None;
        let mut i = 0;
        while i < path_part.len() {
            match &path_part[i] {
                TokenTree::Ident(id) => {
                    last_ident = Some(self.pos(id.span().start()));
                    i += 1;
                }
                TokenTree::Punct(p1) if p1.as_char() == ':' => {
                    if let Some(TokenTree::Punct(p2)) = path_part.get(i + 1)
                        && p2.as_char() == ':'
                    {
                        i += 2;
                    } else {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        last_ident
    }

    pub(super) fn record_macro(
        &mut self,
        name_ident: &syn::Ident,
        tokens: TokenStream,
        direct: bool,
    ) {
        let name = name_ident.to_string();
        if let Some(name) = match name.as_str() {
            "include_str" => Some("include_str"),
            "include_bytes" => Some("include_bytes"),
            _ => None,
        } {
            use syn::parse::Parser;
            let args = syn::punctuated::Punctuated::<syn::LitStr, syn::Token![,]>::parse_terminated;
            let path = args.parse2(tokens).ok().and_then(|literals| {
                let path = literals.first()?;
                (literals.len() == 1 && path.suffix().is_empty()).then(|| path.value())
            });
            self.out.include_inputs.push(IncludeInput {
                at: self.pos(name_ident.span().start()),
                name,
                path,
                direct,
            });
        }
    }

    pub(super) fn scan_tokens_for_macros(&mut self, ts: TokenStream, evaluated: bool) {
        let trees: Vec<TokenTree> = ts.into_iter().collect();
        let mut i = 0;
        while i < trees.len() {
            if let Some(TokenTree::Ident(ident)) = trees.get(i)
                && let Some(TokenTree::Punct(p)) = trees.get(i + 1)
                && p.as_char() == '!'
                && let Some(TokenTree::Group(g)) = trees.get(i + 2)
            {
                let name = ident.to_string();
                if is_format_macro_name(&name)
                    || matches!(name.as_str(), "include_str" | "include_bytes")
                {
                    let syn_ident = syn::Ident::new(&name, ident.span());
                    self.record_macro(&syn_ident, g.stream(), evaluated);
                }
                self.scan_tokens_for_macros(g.stream(), evaluated && expression_macro(&name));
                i += 3;
                continue;
            }
            if let TokenTree::Group(g) = &trees[i] {
                self.scan_tokens_for_macros(g.stream(), evaluated);
            }
            i += 1;
        }
    }
}
