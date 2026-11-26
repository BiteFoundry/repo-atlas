//! What the extraction needs from a source file's syntax tree (syn): call sites with their argument
//! ranges, the conditions around code, match arms, clap subcommand enums, exported functions,
//! string literals and function signatures. Positions are in SCIP's terms (0-based line, UTF-8
//! byte column) so that they line up with the index.
use crate::index::{Pos, Range};
use proc_macro2::{LineColumn, Span, TokenStream, TokenTree};
use quote::ToTokens;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

#[derive(Debug, Clone)]
pub struct Call {
    /// the called name (last path segment or method)
    pub name: String,
    /// where the name is written
    pub at: Pos,
    pub range: Range,
    pub args: Vec<Range>,
    /// the type the first argument names: `T { .. }`, `T::new(..)`, `T::Variant`
    pub arg_type: Option<String>,
}

/// Code that runs only under a condition: an `if` branch or a `match` arm.
#[derive(Debug, Clone)]
pub struct Cond {
    pub range: Range,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub scrutinee: String,
    /// the first string literal in the pattern: `Some(("build", m))` → `build`
    pub pat_str: Option<String>,
    /// the paths the pattern names, outermost first, one list per alternative of an or-pattern:
    /// `Cmd::Pip(Ns { command: PipCmd::Install(a) }) | Cmd::Install(a)` →
    /// `[[Cmd::Pip, Ns, PipCmd::Install], [Cmd::Install]]`
    pub alts: Vec<Vec<PatPath>>,
    pub body: Range,
    pub range: Range,
    /// the arm's code is written in place (a block of several statements, or a closure run on the
    /// spot) rather than handed to one function
    pub inline: bool,
    /// where the `match` expression the arm belongs to starts
    pub match_at: Pos,
    /// in a block of several statements: the statements that are a call (`f(x)?;`,
    /// `Box::pin(g(y)).await`, the block's last expression), in order
    pub call_stmts: Vec<Range>,
}

/// A path in a pattern: `config::Cmd::Gen` and where its last segment is written.
#[derive(Debug, Clone, PartialEq)]
pub struct PatPath {
    pub segs: Vec<String>,
    pub at: Pos,
}

/// A variant of a `#[derive(Subcommand)]` enum.
#[derive(Debug, Clone)]
pub struct Variant {
    pub enum_name: String,
    pub ident: String,
    /// the name on the command line
    pub name: String,
    pub doc: Option<String>,
    /// `#[command(flatten)]`: the variants of the enum it holds are subcommands at this level
    pub flatten: bool,
}

/// A function with a route attribute: `#[get("/items/{id}")]`, `#[route("/x", method = "PUT")]`.
#[derive(Debug, Clone)]
pub struct AttrRoute {
    /// where the attribute's name is written (its last path segment)
    pub attr_at: Pos,
    /// where the function's name is written
    pub at: Pos,
    pub verbs: Vec<String>,
    pub path: String,
}

/// An `impl Trait for Type` block.
#[derive(Debug, Clone)]
pub struct TraitImpl {
    /// where the trait's name is written (its last path segment)
    pub trait_at: Pos,
    pub range: Range,
    /// per method: where its name is written, the name, and its signature
    pub methods: Vec<(Pos, String, Range)>,
}

/// A function other programs call: `#[wasm_bindgen]`, `#[no_mangle]`.
#[derive(Debug, Clone)]
pub struct Export {
    pub at: Pos,
    pub label: String,
    pub verb: &'static str,
}

#[derive(Debug, Default)]
pub struct Syntax {
    pub calls: Vec<Call>,
    pub conds: Vec<Cond>,
    pub arms: Vec<Arm>,
    pub variants: Vec<Variant>,
    pub exports: Vec<Export>,
    pub strings: Vec<(Pos, String)>,
    /// `Command::new("name").about("text")`
    pub abouts: Vec<(String, String)>,
    /// function name position → signature text
    pub signatures: Vec<(Pos, String)>,
    /// function name position → the whole item, attributes and doc comments included
    pub fn_items: Vec<(Pos, Range)>,
    pub attr_routes: Vec<AttrRoute>,
    pub trait_impls: Vec<TraitImpl>,
    /// every `impl` block
    pub impl_blocks: Vec<Range>,
    /// every `loop` and `while` expression (a `while` with its condition)
    pub loops: Vec<Range>,
    /// `Duration::from_secs(600)` and the like with a literal amount: the expression and its
    /// length in milliseconds
    pub durations: Vec<(Range, u64)>,
    /// modules declared `#[cfg(test)] mod name;` at the top of the file, whose code is in another
    /// file: the name and the `#[path]` it gives
    pub test_mods: Vec<(String, Option<String>)>,
    /// names a `use` brings in, with the path they stand for: `use uv::main as uv_main;` →
    /// `("uv_main", ["uv", "main"])`
    pub uses: Vec<(String, Vec<String>)>,
}

/// Route attribute names (actix-web, also rocket and others; the SCIP symbol tells them apart).
const ROUTE_ATTRS: [&str; 9] = [
    "get", "post", "put", "delete", "patch", "head", "options", "trace", "connect",
];

impl Syntax {
    /// The item range of the function named at `at` when `outer`, the range the index gives, covers
    /// the whole `impl` block around it. rust-analyzer does that for methods an attribute macro
    /// rewrites (`#[async_trait]`, which tonic's service traits use).
    pub fn narrow(&self, at: Pos, outer: Range) -> Option<Range> {
        let (_, item) = self.fn_items.iter().find(|(p, _)| *p == at)?;
        let covers_impl = self.impl_blocks.iter().any(|b| {
            b.start <= item.start
                && item.end <= b.end
                && outer.start <= b.start
                && b.end <= outer.end
        });
        (covers_impl && *item != outer).then_some(*item)
    }

    /// Whether a function item is named at `at` (an attribute macro may have turned it into a type).
    pub fn is_fn_at(&self, at: Pos) -> bool {
        self.fn_items.iter().any(|(p, _)| *p == at)
    }
}

/// A whole number written with literals only: `600`, `10 * 60`.
fn literal_number(e: &syn::Expr) -> Option<u64> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(i),
            ..
        }) => i.base10_parse().ok(),
        syn::Expr::Paren(p) => literal_number(&p.expr),
        syn::Expr::Group(g) => literal_number(&g.expr),
        syn::Expr::Binary(b) => {
            let (l, r) = (literal_number(&b.left)?, literal_number(&b.right)?);
            match b.op {
                syn::BinOp::Mul(_) => l.checked_mul(r),
                syn::BinOp::Add(_) => l.checked_add(r),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The length of `Duration::from_secs(n)` (also `from_millis`, `from_mins`, `from_hours` and
/// `Duration::new(s, ns)`) in milliseconds, when it is written with literals.
fn literal_duration(c: &syn::ExprCall) -> Option<u64> {
    let syn::Expr::Path(p) = &*c.func else {
        return None;
    };
    let segs = path_segments(&p.path);
    let [.., ty, f] = segs.as_slice() else {
        return None;
    };
    if ty != "Duration" {
        return None;
    }
    let args: Vec<u64> = c.args.iter().map(literal_number).collect::<Option<_>>()?;
    match (f.as_str(), args.as_slice()) {
        ("from_millis", [n]) => Some(*n),
        ("from_secs", [n]) => n.checked_mul(1_000),
        ("from_mins", [n]) => n.checked_mul(60_000),
        ("from_hours", [n]) => n.checked_mul(3_600_000),
        ("new", [s, ns]) if ns.is_multiple_of(1_000_000) => {
            s.checked_mul(1_000)?.checked_add(ns / 1_000_000)
        }
        _ => None,
    }
}

/// Longest condition label kept, in characters.
const LABEL_MAX: usize = 60;

struct Walker<'a> {
    lines: Vec<&'a str>,
    out: Syntax,
    /// the type of each `impl` block around the code being walked, innermost last
    self_types: Vec<String>,
    /// how many inline `mod x { … }` blocks are around the code being walked
    inline_mods: usize,
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(s: String) -> String {
    if s.chars().count() <= LABEL_MAX {
        return s;
    }
    let mut t: String = s.chars().take(LABEL_MAX - 1).collect();
    t.push('…');
    t
}

/// The name clap gives a variant: `GenProto` → `gen-proto`, `GenerateJSONSchema` →
/// `generate-json-schema` (a run of capitals is one word).
fn kebab(ident: &str) -> String {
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

fn path_segments(p: &syn::Path) -> Vec<String> {
    p.segments.iter().map(|s| s.ident.to_string()).collect()
}

/// Every `use` name with the path it stands for; a glob (`use a::*`) brings no name.
fn use_names(t: &syn::UseTree, prefix: &mut Vec<String>, out: &mut Vec<(String, Vec<String>)>) {
    match t {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            use_names(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let mut full = prefix.clone();
            full.push(n.ident.to_string());
            out.push((n.ident.to_string(), full));
        }
        syn::UseTree::Rename(r) => {
            let mut full = prefix.clone();
            full.push(r.ident.to_string());
            out.push((r.rename.to_string(), full));
        }
        syn::UseTree::Group(g) => {
            for t in &g.items {
                use_names(t, prefix, out);
            }
        }
        syn::UseTree::Glob(_) => {}
    }
}

/// A statement or arm body that is a call, under `?`, `.await`, `return` and parentheses.
fn is_call(e: &syn::Expr) -> bool {
    match e {
        syn::Expr::Call(_) | syn::Expr::MethodCall(_) => true,
        syn::Expr::Try(t) => is_call(&t.expr),
        syn::Expr::Await(a) => is_call(&a.base),
        syn::Expr::Paren(p) => is_call(&p.expr),
        syn::Expr::Return(r) => r.expr.as_deref().is_some_and(is_call),
        _ => false,
    }
}

/// Most alternatives kept for one pattern.
const ALTS_MAX: usize = 16;

/// Every pairing of one alternative from each part, the parts' paths joined in order.
fn product(parts: Vec<Vec<Vec<PatPath>>>) -> Vec<Vec<PatPath>> {
    let mut out: Vec<Vec<PatPath>> = vec![Vec::new()];
    for alts in parts {
        if alts.iter().all(Vec::is_empty) {
            continue;
        }
        let mut next = Vec::new();
        for a in &out {
            for b in &alts {
                if next.len() < ALTS_MAX {
                    next.push(a.iter().chain(b).cloned().collect());
                }
            }
        }
        out = next;
    }
    out
}

/// The type an expression names, for guessing what goes into a channel.
fn named_type(e: &syn::Expr) -> Option<String> {
    let upper = |s: &String| s.chars().next().is_some_and(char::is_uppercase);
    match e {
        syn::Expr::Struct(s) => path_segments(&s.path).last().cloned(),
        syn::Expr::Call(c) => match &*c.func {
            syn::Expr::Path(p) => {
                let segs = path_segments(&p.path);
                match segs.len() {
                    0 => None,
                    1 => segs.first().filter(|s| upper(s)).cloned(),
                    n => segs.get(n - 2).filter(|s| upper(s)).cloned(),
                }
            }
            _ => None,
        },
        syn::Expr::Path(p) => {
            let segs = path_segments(&p.path);
            (segs.len() >= 2)
                .then(|| segs[segs.len() - 2].clone())
                .filter(upper)
        }
        syn::Expr::Reference(r) => named_type(&r.expr),
        syn::Expr::Paren(p) => named_type(&p.expr),
        _ => None,
    }
}

fn attr_is(a: &syn::Attribute, name: &str) -> bool {
    a.path().segments.last().is_some_and(|s| s.ident == name)
}

/// `name = "value"` (or `name = ident`, as `js_name` allows) inside an attribute's arguments.
fn attr_value(a: &syn::Attribute, key: &str) -> Option<String> {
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

fn has_flag(a: &syn::Attribute, flag: &str) -> bool {
    let syn::Meta::List(l) = &a.meta else {
        return false;
    };
    l.tokens
        .clone()
        .into_iter()
        .any(|t| matches!(t, TokenTree::Ident(i) if i == flag))
}

fn doc_of(attrs: &[syn::Attribute]) -> Option<String> {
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
    crate::source::first_sentence(&lines.join("\n"))
}

impl Walker<'_> {
    fn pat_path(&self, p: &syn::Path) -> PatPath {
        let mut segs = path_segments(p);
        // `Self::GenProto` inside `impl Command` names `Command::GenProto`
        if segs.len() > 1
            && segs[0] == "Self"
            && let Some(t) = self.self_types.last()
        {
            segs[0] = t.clone();
        }
        let at = p.segments.last().map_or(Pos { line: 0, col: 0 }, |s| {
            self.pos(s.ident.span().start())
        });
        PatPath { segs, at }
    }

    /// The paths a pattern names, one list per alternative (see [`Arm::alts`]). A pattern wrapped
    /// in `Some(…)` or `Ok(…)` gives the paths inside (`Some(Cmd::Gen)`, where the subcommand is
    /// optional).
    fn pat_alts(&self, p: &syn::Pat) -> Vec<Vec<PatPath>> {
        let parts = |head: Option<PatPath>, inner: Vec<&syn::Pat>| {
            let mut parts = vec![vec![head.into_iter().collect()]];
            parts.extend(inner.into_iter().map(|p| self.pat_alts(p)));
            product(parts)
        };
        match p {
            syn::Pat::Path(p) => vec![vec![self.pat_path(&p.path)]],
            syn::Pat::TupleStruct(t) => {
                let head = self.pat_path(&t.path);
                if let ([w], 1) = (head.segs.as_slice(), t.elems.len())
                    && (w == "Some" || w == "Ok")
                {
                    return self.pat_alts(&t.elems[0]);
                }
                parts(Some(head), t.elems.iter().collect())
            }
            syn::Pat::Struct(s) => parts(
                Some(self.pat_path(&s.path)),
                s.fields.iter().map(|f| &*f.pat).collect(),
            ),
            syn::Pat::Tuple(t) => parts(None, t.elems.iter().collect()),
            syn::Pat::Reference(r) => self.pat_alts(&r.pat),
            syn::Pat::Paren(p) => self.pat_alts(&p.pat),
            syn::Pat::Ident(i) => match &i.subpat {
                Some((_, sub)) => self.pat_alts(sub),
                None => vec![Vec::new()],
            },
            syn::Pat::Or(o) => {
                let mut out: Vec<Vec<PatPath>> = Vec::new();
                for c in &o.cases {
                    for a in self.pat_alts(c) {
                        if out.len() < ALTS_MAX {
                            out.push(a);
                        }
                    }
                }
                out
            }
            _ => vec![Vec::new()],
        }
    }

    fn pos(&self, lc: LineColumn) -> Pos {
        let line = lc.line.saturating_sub(1);
        let text = self.lines.get(line).copied().unwrap_or("");
        let col = text
            .char_indices()
            .nth(lc.column)
            .map_or(text.len(), |(b, _)| b);
        Pos {
            line: line as u32,
            col: col as u32,
        }
    }

    fn range(&self, s: Span) -> Range {
        Range {
            start: self.pos(s.start()),
            end: self.pos(s.end()),
        }
    }

    fn text(&self, s: Span) -> String {
        let r = self.range(s);
        let (a, b) = (r.start.line as usize, r.end.line as usize);
        if a >= self.lines.len() || b >= self.lines.len() {
            return String::new();
        }
        if a == b {
            let l = self.lines[a];
            return l
                .get(r.start.col as usize..r.end.col as usize)
                .unwrap_or("")
                .to_string();
        }
        let mut s = self.lines[a]
            .get(r.start.col as usize..)
            .unwrap_or("")
            .to_string();
        for l in &self.lines[a + 1..b] {
            s.push('\n');
            s.push_str(l);
        }
        s.push('\n');
        s.push_str(self.lines[b].get(..r.end.col as usize).unwrap_or(""));
        s
    }

    fn strings_in(&mut self, ts: TokenStream) {
        for t in ts {
            match t {
                TokenTree::Group(g) => self.strings_in(g.stream()),
                TokenTree::Literal(l) => {
                    if let Ok(s) = syn::parse_str::<syn::LitStr>(&l.to_string()) {
                        let at = self.pos(l.span().start());
                        self.out.strings.push((at, s.value()));
                    }
                }
                _ => {}
            }
        }
    }

    fn call(&mut self, name: &syn::Ident, whole: Span, args: Vec<&syn::Expr>) {
        let arg_type = args.first().and_then(|e| named_type(e));
        let args = args.iter().map(|a| self.range(a.span())).collect();
        self.out.calls.push(Call {
            name: name.to_string(),
            at: self.pos(name.span().start()),
            range: self.range(whole),
            args,
            arg_type,
        });
    }

    fn signature(&mut self, ident: &syn::Ident, sig: &syn::Signature) {
        let text = one_line(&self.text(sig.span()));
        self.out
            .signatures
            .push((self.pos(ident.span().start()), text));
    }

    fn fn_item(&mut self, ident: &syn::Ident, whole: Span) {
        let r = self.range(whole);
        self.out.fn_items.push((self.pos(ident.span().start()), r));
    }

    /// `#[get("/path")]` and `#[route("/path", method = "GET", method = "POST")]`.
    fn attr_route(&mut self, attrs: &[syn::Attribute], ident: &syn::Ident) {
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
    fn exports(&mut self, attrs: &[syn::Attribute], ident: &syn::Ident, owner: Option<&str>) {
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

impl<'ast> Visit<'ast> for Walker<'_> {
    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        self.call(&e.method, e.span(), e.args.iter().collect());
        if e.method == "about"
            && let Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(about),
                ..
            })) = e.args.first()
        {
            // walk down the builder chain to Command::new("name")
            let mut r = &*e.receiver;
            while let syn::Expr::MethodCall(m) = r {
                r = &m.receiver;
            }
            if let syn::Expr::Call(c) = r
                && let syn::Expr::Path(p) = &*c.func
                && p.path.segments.last().is_some_and(|s| s.ident == "new")
                && let Some(syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(name),
                    ..
                })) = c.args.first()
            {
                self.out
                    .abouts
                    .push((name.value(), one_line(&about.value())));
            }
        }
        visit::visit_expr_method_call(self, e);
    }

    fn visit_expr_call(&mut self, e: &'ast syn::ExprCall) {
        if let Some(ms) = literal_duration(e) {
            let r = self.range(e.span());
            self.out.durations.push((r, ms));
        }
        if let syn::Expr::Path(p) = &*e.func
            && let Some(last) = p.path.segments.last()
        {
            let ident = last.ident.clone();
            self.call(&ident, e.span(), e.args.iter().collect());
        }
        visit::visit_expr_call(self, e);
    }

    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        let r = self.range(e.span());
        self.out.loops.push(r);
        visit::visit_expr_loop(self, e);
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        let r = self.range(e.span());
        self.out.loops.push(r);
        visit::visit_expr_while(self, e);
    }

    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        let cond = one_line(&self.text(e.cond.span()));
        let then = self.range(e.then_branch.span());
        self.out.conds.push(Cond {
            range: then,
            label: clip(format!("[{cond}]")),
        });
        if let Some((_, other)) = &e.else_branch
            && let syn::Expr::Block(b) = &**other
        {
            let r = self.range(b.span());
            self.out.conds.push(Cond {
                range: r,
                label: clip(format!("[{cond} 아님]")),
            });
        }
        visit::visit_expr_if(self, e);
    }

    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        let scrutinee = one_line(&self.text(e.expr.span()));
        let match_at = self.pos(e.span().start());
        for arm in &e.arms {
            let mut pat = one_line(&self.text(arm.pat.span()));
            if let Some((_, g)) = &arm.guard {
                pat = format!("{pat} if {}", one_line(&self.text(g.span())));
            }
            let label = if scrutinee.chars().count() <= 24 {
                format!("[{scrutinee} = {pat}]")
            } else {
                format!("[{pat}]")
            };
            let body = self.range(arm.body.span());
            self.out.conds.push(Cond {
                range: body,
                label: clip(label),
            });
            let pat_str = arm
                .pat
                .to_token_stream()
                .into_iter()
                .find_map(|t| first_str(&t));
            let alts = self.pat_alts(&arm.pat);
            let range = self.range(arm.span());
            let call_stmts = match &*arm.body {
                syn::Expr::Block(b) if b.block.stmts.len() > 1 => b
                    .block
                    .stmts
                    .iter()
                    .filter_map(|s| match s {
                        syn::Stmt::Expr(e, _) if is_call(e) => Some(self.range(e.span())),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            let inline = match &*arm.body {
                syn::Expr::Closure(_) => true,
                syn::Expr::Block(b) => b.block.stmts.len() > 1,
                syn::Expr::Call(c) => {
                    matches!(&*c.func, syn::Expr::Closure(_))
                        || matches!(&*c.func, syn::Expr::Paren(p) if matches!(&*p.expr, syn::Expr::Closure(_)))
                }
                _ => false,
            };
            self.out.arms.push(Arm {
                scrutinee: scrutinee.clone(),
                pat_str,
                alts,
                body,
                range,
                inline,
                match_at,
                call_stmts,
            });
        }
        visit::visit_expr_match(self, e);
    }

    fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
        let at = self.pos(l.span().start());
        self.out.strings.push((at, l.value()));
    }

    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.strings_in(m.tokens.clone());
        visit::visit_macro(self, m);
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        let cfg_test = m.attrs.iter().any(|a| {
            attr_is(a, "cfg")
                && a.meta
                    .to_token_stream()
                    .to_string()
                    .split_whitespace()
                    .collect::<String>()
                    == "cfg(test)"
        });
        if m.content.is_none() && cfg_test && self.inline_mods == 0 {
            let path = m
                .attrs
                .iter()
                .find(|a| attr_is(a, "path"))
                .and_then(|a| match &a.meta {
                    syn::Meta::NameValue(nv) => match &nv.value {
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(s),
                            ..
                        }) => Some(s.value()),
                        _ => None,
                    },
                    _ => None,
                });
            self.out.test_mods.push((m.ident.to_string(), path));
        }
        let inline = m.content.is_some();
        self.inline_mods += usize::from(inline);
        visit::visit_item_mod(self, m);
        self.inline_mods -= usize::from(inline);
    }

    fn visit_item_enum(&mut self, e: &'ast syn::ItemEnum) {
        let sub = e
            .attrs
            .iter()
            .any(|a| attr_is(a, "derive") && (has_flag(a, "Subcommand") || has_flag(a, "Parser")));
        if sub {
            for v in &e.variants {
                // `#[command(external_subcommand)]` takes any name the others do not
                let external = v.attrs.iter().any(|a| {
                    (attr_is(a, "command") || attr_is(a, "clap"))
                        && has_flag(a, "external_subcommand")
                });
                if external {
                    continue;
                }
                let rename = v
                    .attrs
                    .iter()
                    .filter(|a| attr_is(a, "command") || attr_is(a, "clap"))
                    .find_map(|a| attr_value(a, "name"));
                let flatten = v.attrs.iter().any(|a| {
                    (attr_is(a, "command") || attr_is(a, "clap")) && has_flag(a, "flatten")
                });
                self.out.variants.push(Variant {
                    enum_name: e.ident.to_string(),
                    ident: v.ident.to_string(),
                    name: rename.unwrap_or_else(|| kebab(&v.ident.to_string())),
                    doc: doc_of(&v.attrs),
                    flatten,
                });
            }
        }
        visit::visit_item_enum(self, e);
    }

    fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
        use_names(&u.tree, &mut Vec::new(), &mut self.out.uses);
        visit::visit_item_use(self, u);
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        self.signature(&f.sig.ident, &f.sig);
        self.fn_item(&f.sig.ident, f.span());
        self.exports(&f.attrs, &f.sig.ident, None);
        self.attr_route(&f.attrs, &f.sig.ident);
        visit::visit_item_fn(self, f);
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if i.attrs.iter().any(|a| attr_is(a, "wasm_bindgen"))
            && let syn::Type::Path(tp) = &*i.self_ty
            && let Some(ty) = tp.path.segments.last().map(|s| s.ident.to_string())
        {
            for item in &i.items {
                if let syn::ImplItem::Fn(f) = item
                    && matches!(f.vis, syn::Visibility::Public(_))
                {
                    self.exports(&f.attrs, &f.sig.ident, Some(&ty));
                }
            }
        }
        let range = self.range(i.span());
        self.out.impl_blocks.push(range);
        let self_type = match &*i.self_ty {
            syn::Type::Path(tp) => tp
                .path
                .segments
                .last()
                .map(|s| s.ident.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        if let Some((_, path, _)) = &i.trait_
            && let Some(last) = path.segments.last()
        {
            let methods = i
                .items
                .iter()
                .filter_map(|item| match item {
                    syn::ImplItem::Fn(f) => Some((
                        self.pos(f.sig.ident.span().start()),
                        f.sig.ident.to_string(),
                        self.range(f.sig.span()),
                    )),
                    _ => None,
                })
                .collect();
            self.out.trait_impls.push(TraitImpl {
                trait_at: self.pos(last.ident.span().start()),
                range,
                methods,
            });
        }
        self.self_types.push(self_type);
        visit::visit_item_impl(self, i);
        self.self_types.pop();
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        self.signature(&f.sig.ident, &f.sig);
        self.fn_item(&f.sig.ident, f.span());
        visit::visit_impl_item_fn(self, f);
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        self.signature(&f.sig.ident, &f.sig);
        visit::visit_trait_item_fn(self, f);
    }
}

fn first_str(t: &TokenTree) -> Option<String> {
    match t {
        TokenTree::Group(g) => g.stream().into_iter().find_map(|t| first_str(&t)),
        TokenTree::Literal(l) => syn::parse_str::<syn::LitStr>(&l.to_string())
            .ok()
            .map(|s| s.value()),
        _ => None,
    }
}

/// `None` when the file does not parse (syn's grammar is older or newer than the code).
pub fn parse(text: &str) -> Option<Syntax> {
    let file = syn::parse_file(text).ok()?;
    let mut w = Walker {
        lines: text.lines().collect(),
        out: Syntax::default(),
        self_types: Vec::new(),
        inline_mods: 0,
    };
    w.visit_file(&file);
    let mut out = w.out;
    out.calls.sort_by_key(|c| c.at);
    out.strings.sort_by_key(|s| s.0);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_conditions_and_arms() {
        let src = "fn f(x: u32) {\n    if x > 1 { g(Item { a: 1 }); } else { h(é, \"/v1\") }\n    match cmd.sub() {\n        Some((\"build\", m)) => b(m),\n        _ => {}\n    }\n}\n";
        let s = parse(src).expect("parse");
        let names: Vec<&str> = s.calls.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["g", "h", "sub", "b"]);
        assert_eq!(s.calls[0].arg_type.as_deref(), Some("Item"));
        assert_eq!(s.calls[0].at, Pos { line: 1, col: 15 });
        let labels: Vec<&str> = s.conds.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "[x > 1]",
                "[x > 1 아님]",
                "[cmd.sub() = Some((\"build\", m))]",
                "[cmd.sub() = _]"
            ]
        );
        assert_eq!(s.arms[0].pat_str.as_deref(), Some("build"));
        assert_eq!(
            s.strings,
            [
                (Pos { line: 1, col: 48 }, "/v1".to_string()),
                (Pos { line: 3, col: 14 }, "build".to_string())
            ]
        );
        assert_eq!(s.signatures[0].1, "fn f(x: u32)");
    }

    #[test]
    fn route_attributes_and_trait_impls() {
        let src = "#[get(\"/a/{id}\")]\nasync fn a() {}\n#[route(\"/b\", method = \"GET\", method = \"POST\")]\nfn b() {}\n#[tonic::async_trait]\nimpl svc::Greeter for G {\n    async fn say_hi(&self) {}\n    async fn bye(&self) {}\n}\n";
        let s = parse(src).expect("parse");
        let r: Vec<(&str, Vec<&str>, Pos)> = s
            .attr_routes
            .iter()
            .map(|r| {
                (
                    r.path.as_str(),
                    r.verbs.iter().map(String::as_str).collect(),
                    r.at,
                )
            })
            .collect();
        assert_eq!(
            r,
            [
                ("/a/{id}", vec!["GET"], Pos { line: 1, col: 9 }),
                ("/b", vec!["GET", "POST"], Pos { line: 3, col: 3 })
            ]
        );
        assert_eq!(s.attr_routes[0].attr_at, Pos { line: 0, col: 2 });
        let t = &s.trait_impls[0];
        assert_eq!(t.trait_at, Pos { line: 5, col: 10 });
        let names: Vec<&str> = t.methods.iter().map(|m| m.1.as_str()).collect();
        assert_eq!(names, ["say_hi", "bye"]);
        // the index gives an async_trait method the impl block's range: narrowed to the method
        let whole = Range {
            start: Pos { line: 4, col: 0 },
            end: Pos { line: 8, col: 1 },
        };
        let say_hi = Pos { line: 6, col: 13 };
        assert_eq!(
            s.narrow(say_hi, whole),
            Some(Range {
                start: Pos { line: 6, col: 4 },
                end: Pos { line: 6, col: 29 }
            })
        );
        // a function's own range stays
        let a = s.fn_items[0];
        assert_eq!(s.narrow(a.0, a.1), None);
        assert!(s.is_fn_at(Pos { line: 1, col: 9 }) && !s.is_fn_at(Pos { line: 0, col: 2 }));
    }

    #[test]
    fn loops_and_literal_durations() {
        let src = "fn f() {\n    let t = interval(Duration::from_secs(10 * 60));\n    loop {\n        sleep(std::time::Duration::from_millis(500));\n    }\n    while go() { sleep(Duration::new(2, 0)); }\n    sleep(Duration::from_secs(N));\n    sleep(Duration::from_secs_f64(0.5));\n    sleep(Duration::from_mins(1) * 2);\n}\n";
        let s = parse(src).expect("parse");
        let at = |line, col| Pos { line, col };
        assert_eq!(
            s.loops,
            [
                Range {
                    start: at(2, 4),
                    end: at(4, 5)
                },
                Range {
                    start: at(5, 4),
                    end: at(5, 46)
                }
            ]
        );
        let d: Vec<(Pos, u64)> = s.durations.iter().map(|(r, ms)| (r.start, *ms)).collect();
        // from_mins(1) on its own still has a length; `* 2` is what the caller passes
        assert_eq!(
            d,
            [
                (at(1, 21), 600_000),
                (at(3, 14), 500),
                (at(5, 23), 2_000),
                (at(8, 10), 60_000)
            ]
        );
    }

    #[test]
    fn nested_patterns_calls_and_uses() {
        let src = "use a::{b::c as d, e};
fn f() {
    match x {
        A::B(N { c: v @ (C::D(_) | C::E { .. }), .. }) => {
            let y = g();
            h(y)?;
            Box::pin(k(y)).await
        }
        A::F(z) if z => {}
    }
}
";
        let s = parse(src).expect("parse");
        let segs = |a: &Arm| -> Vec<Vec<String>> {
            a.alts
                .iter()
                .map(|alt| alt.iter().map(|p| p.segs.join("::")).collect())
                .collect()
        };
        assert_eq!(
            segs(&s.arms[0]),
            [vec!["A::B", "N", "C::D"], vec!["A::B", "N", "C::E"]]
        );
        assert_eq!(segs(&s.arms[1]), [vec!["A::F"]]);
        assert_eq!(s.arms[0].alts[0][2].at, Pos { line: 3, col: 28 });
        assert_eq!(s.arms[0].match_at, s.arms[1].match_at);
        let starts: Vec<u32> = s.arms[0].call_stmts.iter().map(|r| r.start.line).collect();
        assert_eq!(starts, [5, 6]);
        assert!(s.arms[1].call_stmts.is_empty());
        assert_eq!(
            s.uses,
            [
                (
                    "d".to_string(),
                    vec!["a".to_string(), "b".into(), "c".into()]
                ),
                ("e".to_string(), vec!["a".to_string(), "e".into()])
            ]
        );
    }

    #[test]
    fn subcommands_and_exports() {
        let src = "#[derive(Subcommand)]\nenum Cmd {\n    /// Lists items. More.\n    ListAll,\n    #[command(name = \"rm\")]\n    Remove,\n}\n#[wasm_bindgen]\nimpl S {\n    #[wasm_bindgen(constructor)]\n    pub fn new() -> S { S }\n    #[wasm_bindgen(js_name = reachAll)]\n    pub fn reach_all(&self) {}\n    fn private(&self) {}\n}\n#[unsafe(no_mangle)]\npub extern \"C\" fn ffi() {}\n";
        let s = parse(src).expect("parse");
        let v: Vec<(&str, Option<&str>)> = s
            .variants
            .iter()
            .map(|v| (v.name.as_str(), v.doc.as_deref()))
            .collect();
        assert_eq!(v, [("list-all", Some("Lists items.")), ("rm", None)]);
        assert_eq!(kebab("GenerateJSONSchema"), "generate-json-schema");
        assert_eq!(kebab("Self_"), "self");
        assert_eq!(kebab("GenProto"), "gen-proto");
        assert_eq!(kebab("UpdateShell"), "update-shell");
        let arms = "impl Cmd {\n    fn run(&self) {\n        match self {\n            Self::ListAll => a(),\n            _ => {}\n        }\n        match o {\n            Some(cli::Cmd::Remove { x }) => b(x),\n            Ok(&Cmd::ListAll) => {}\n            Some(x) => c(x),\n        }\n    }\n}\n";
        let mods = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\n#[path = \"t/x.rs\"]\nmod x;\n#[cfg(not(test))]\nmod y;\nmod z { #[cfg(test)] mod w; }\n#[cfg(test)]\nmod inline {}\n";
        let m = parse(mods).expect("parse");
        assert_eq!(
            m.test_mods,
            [
                ("tests".to_string(), None),
                ("x".to_string(), Some("t/x.rs".to_string()))
            ]
        );
        let p = parse(arms).expect("parse");
        let paths: Vec<Vec<&str>> = p
            .arms
            .iter()
            .map(|a| {
                a.alts[0]
                    .iter()
                    .flat_map(|p| &p.segs)
                    .map(String::as_str)
                    .collect()
            })
            .collect();
        assert_eq!(
            paths,
            [
                vec!["Cmd", "ListAll"],
                vec![],
                vec!["cli", "Cmd", "Remove"],
                vec!["Cmd", "ListAll"],
                vec![]
            ]
        );
        assert_eq!(p.arms[2].alts[0][0].at, Pos { line: 7, col: 27 });
        let e: Vec<(&str, &str)> = s
            .exports
            .iter()
            .map(|e| (e.label.as_str(), e.verb))
            .collect();
        assert_eq!(e, [("new S", "WASM"), ("S.reachAll", "WASM"), ("ffi", "C")]);
    }
}
